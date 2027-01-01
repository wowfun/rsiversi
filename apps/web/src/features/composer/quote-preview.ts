import {quoteExclusions, rangeToMarkdown} from "./range-to-markdown.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import { t } from "../../kernel/i18n.ts";
import { buttonTip } from "../../primitives/button-tip.ts";
import { icon } from "../../primitives/icon.ts";

export function splitLeadingBlockquotes(text: string): { quotes: string[]; body: string } {
  if (!/^ {0,3}>/.test(text)) return { quotes: [], body: text };
  const lines = text.split(/\r?\n/);
  const quotes: string[] = [];
  let i = 0;
  while (i < lines.length) {
    if (!/^ {0,3}>/.test(lines[i]!)) break;
    const block: string[] = [];
    while (i < lines.length && /^ {0,3}>/.test(lines[i]!)) {
      block.push(lines[i]!.replace(/^ {0,3}>\s?/, ""));
      i++;
    }
    const joined = block.join("\n").trim();
    if (joined) quotes.push(joined);
    while (i < lines.length && lines[i]!.trim() === "") i++;
  }
  return { quotes, body: lines.slice(i).join("\n") };
}

export function renderUserContent(
  host: HTMLElement,
  text: string,
  paint: (container: HTMLElement, part: string) => void,
) {
  const {quotes, body} = splitLeadingBlockquotes(text);
  if (!quotes.length) return paint(host, text);
  const doc = host.ownerDocument;
  for (const quote of quotes) {
    const block = doc.createElement("blockquote");
    block.className = "rsi-user-quote";
    host.append(block);
    paint(block, quote);
  }
  if (body.trim()) {
    const rest = doc.createElement("div");
    rest.className = "rsi-user-body-text";
    host.append(rest);
    paint(rest, body);
  }
}

export interface QuotePreviewController {
  readonly quoteStrip: HTMLElement;
  readonly floatingAction: HTMLButtonElement;
  showQuotes(quotes: string[]): void;
  addQuote(text: string): void;
  refreshLabels(): void;
  dismiss(): void;
  dispose(): void;
}

export interface QuotePreviewOptions {
  doc: Document;
  stage: HTMLElement;
  scrollPort: HTMLElement;
  transcript: HTMLElement;
  input: HTMLElement;
  quotes: string[];
  onQuotesChange?: () => void;
  interaction?(trigger: "selection" | "contextmenu"): SlotAuthorityHandle | undefined;
}

function selectionAnchor(range: Range, bounds: DOMRect) {
  let first: DOMRect | undefined;
  let left = 0;
  let right = 0;
  for (const rect of range.getClientRects()) {
    if (!rect.width || !rect.height || rect.bottom <= bounds.top || rect.top >= bounds.bottom) continue;
    if (!first) {
      first = rect;
      left = rect.left;
      right = rect.right;
      continue;
    }
    const overlap = Math.min(first.bottom, rect.bottom) - Math.max(first.top, rect.top);
    if (overlap * 2 <= Math.max(first.height, rect.height)) break;
    left = Math.min(left, rect.left);
    right = Math.max(right, rect.right);
  }
  if (first) return {left, width:right-left, top:first.top, bottom:first.bottom};
}

export function createQuotePreviewController(options: QuotePreviewOptions): QuotePreviewController {
  const { doc, stage, scrollPort, transcript, input, onQuotesChange } = options;
  let quotes = options.quotes;

  const quoteStrip = doc.createElement("span");
  quoteStrip.className = "rsi-composer-quotes";

  const floatingAction = doc.createElement("button");
  floatingAction.type = "button";
  floatingAction.className = "rsi-quote-selection-btn";
  floatingAction.dataset.action = "quote-selection";
  floatingAction.hidden = true;

  const surface = doc.createElement("div");
  surface.className = "rsi-text-interaction";
  let range: Range | undefined;
  let mutations: MutationObserver | undefined;
  let outlet: SlotOutletController | undefined;

  function refreshLabels(): void {
    floatingAction.textContent = t("composer.quoteAction");
    for (const button of quoteStrip.querySelectorAll(".rsi-quote-chip-remove")) {
      button.setAttribute("aria-label", t("composer.removeQuote"));
    }
  }
  function renderQuotes() {
    quoteStrip.replaceChildren();
    for (const text of quotes) appendChip(text);
    quoteStrip.hidden = !quotes.length;
  }
  refreshLabels();
  renderQuotes();

  function addQuote(raw: string): void {
    const full = raw.trim();
    if (!full) return;
    quotes.push(full);
    appendChip(full);
    quoteStrip.hidden = false;
    quoteStrip.lastElementChild?.scrollIntoView({block:"nearest",inline:"nearest"});
    onQuotesChange?.();
  }

  function appendChip(full: string): void {
    const chip = doc.createElement("span");
    chip.className = "rsi-quote-chip";
    chip.dataset.quotePreview = "true";
    const text = doc.createElement("button");
    text.type = "button";
    text.className = "rsi-quote-excerpt";
    text.dataset.action = "preview-quote";
    // Only shape a short line in the editor. Keep a UTF-16 pair together at the cut.
    const end = full.length > 96 && full.codePointAt(95)! > 0xffff ? 97 : 96;
    text.textContent = full.length > end ? full.slice(0, end) + "…" : full;
    const tip = buttonTip(text, "rsi-quote-preview");
    tip.tabIndex = 0;
    tip.setAttribute("role", "region");
    tip.ariaLabelledByElements = [text];
    tip.addEventListener("beforetoggle", event => {
      tip.textContent = event.newState === "open" ? full : "";
    });
    const remove = doc.createElement("button");
    remove.type = "button";
    remove.className = "rsi-quote-chip-remove";
    remove.dataset.action = "remove-quote";
    remove.setAttribute("aria-label", t("composer.removeQuote"));
    remove.ariaDescribedByElements = [text];
    remove.append(icon(doc, "close"));
    remove.onclick = () => {
      const index = Array.prototype.indexOf.call(quoteStrip.children, chip);
      if (index < 0) return;
      quotes.splice(index, 1);
      chip.remove();
      quoteStrip.hidden = quotes.length === 0;
      onQuotesChange?.();
      input.focus();
    };
    chip.append(text, tip, remove);
    quoteStrip.append(chip);
  }

  function source(node: Node | null) {
    const el = node?.nodeType === 1 ? node as Element : node?.parentElement;
    if (!el || !transcript.contains(el) ||
        el.closest(quoteExclusions)) return;
    return el.closest("[data-text-interaction-source]");
  }

  function currentSelection() {
    const selection = doc.defaultView!.getSelection();
    if (!selection?.rangeCount || selection.isCollapsed ||
        !source(selection.anchorNode) || !source(selection.focusNode)) return;
    return selection;
  }

  function selected() {
    if (!range) return;
    const selection = currentSelection();
    if (selection?.getRangeAt(0) === range) return selection;
  }

  function place(anchor: Pick<DOMRect, "left" | "width" | "top" | "bottom">, bounds: DOMRect, parent: DOMRect) {
    const {width, height} = surface.getBoundingClientRect();
    const right = anchor.left + anchor.width + 8;
    const above = anchor.top - height - 8;
    const beside = above < parent.top && right + width + 4 <= bounds.right;
    const center = anchor.left + (anchor.width - width) / 2;
    const left = beside ? right : Math.max(bounds.left + 4, Math.min(bounds.right - width - 4, center));
    const y = above >= parent.top ? above : beside ? (anchor.top + anchor.bottom - height) / 2 : anchor.bottom + 8;
    const top = Math.min(parent.bottom - height, y);
    surface.style.left = Math.round(left - parent.left) + "px";
    surface.style.top = Math.round(Math.max(parent.top, top) - parent.top) + "px";
  }

  function inspectSelection(event: Event) {
    const menu = event.type === "contextmenu" ? event as MouseEvent : undefined;
    if (event.type === "pointerup" && (event as PointerEvent).button > 0) return;
    const trigger = menu ? "contextmenu" : "selection";
    const selectionRange = currentSelection()?.getRangeAt(0);
    const target = menu && source(menu.target as Node);
    if (menu ? !target : !selectionRange) return hideFloating();
    if (!menu && selectionRange === range) return;
    const owner = options.interaction?.(trigger);
    if (menu && !owner) return;
    hideFloating();
    range = target && selectionRange && !target.contains(selectionRange.commonAncestorContainer) ? undefined : selectionRange;
    const parent = stage.getBoundingClientRect();
    const bounds = transcript.getBoundingClientRect();
    const anchor = menu ? new DOMRect(menu.clientX, menu.clientY) : selectionAnchor(selectionRange!, parent);
    if (!anchor) { range = undefined; return; }
    floatingAction.hidden = false;
    surface.hidden = false;
    stage.append(surface);
    if (owner) {
      const mounted = owner.mountOutlet(surface, {
        entryKey:trigger,
        props:valid => ({
          trigger,
          readText:() => valid() ? selected()?.toString().trim() || null : null,
          clearSelection() { if (valid()) selected()?.removeAllRanges(); },
          dismiss() { if (valid()) hideFloating(); },
        }),
        fallback:menu ? undefined : floatingAction,
        onSelection(layer, focused) {
          if (!layer && menu) return hideFloating();
          place(anchor, bounds, parent);
          if (focused) surface.querySelector<HTMLElement>("button, a, [tabindex]")?.focus({preventScroll:true});
        },
      });
      if (!surface.isConnected) return mounted.dispose();
      outlet = mounted;
      if (menu) menu.preventDefault();
    } else {
      surface.replaceChildren(floatingAction);
      place(anchor, bounds, parent);
    }
    doc.addEventListener("pointerdown", outside, true);
    doc.addEventListener("keydown", escape, true);
    doc.addEventListener("selectionchange", changed);
    // A DOM replacement can collapse a live Range without firing selectionchange.
    if (range) {
      mutations ??= new doc.defaultView!.MutationObserver(() => { if (range?.collapsed) hideFloating(); });
      mutations.observe(transcript, {subtree:true, childList:true, characterData:true});
    }
    scrollPort.addEventListener("scroll", hideFloating, {passive:true});
    doc.defaultView!.addEventListener("resize", hideFloating);
  }

  surface.addEventListener("pointerdown", event => event.preventDefault());
  floatingAction.addEventListener("click", () => {
    if (!floatingAction.isConnected) return;
    const selection = selected();
    const text = selection && rangeToMarkdown(selection.getRangeAt(0));
    if (text) selection!.removeAllRanges();
    hideFloating();
    if (text) addQuote(text);
  });

  function shifted(event: KeyboardEvent) {
    if (event.shiftKey || event.key === "Shift") inspectSelection(event);
  }
  function outside(event: Event) {
    if (!surface.contains(event.target as Node)) hideFloating();
  }
  function escape(event: KeyboardEvent) {
    if (event.key === "Escape") hideFloating();
  }
  function changed() {
    if (range && !selected()) hideFloating();
  }
  function hideFloating() {
    if (floatingAction.hidden) return;
    doc.removeEventListener("pointerdown", outside, true);
    doc.removeEventListener("keydown", escape, true);
    doc.removeEventListener("selectionchange", changed);
    mutations?.disconnect();
    scrollPort.removeEventListener("scroll", hideFloating);
    doc.defaultView!.removeEventListener("resize", hideFloating);
    range = undefined;
    floatingAction.hidden = true;
    outlet?.dispose();
    outlet = undefined;
    surface.remove();
  }

  function keepSelection(event: MouseEvent) {
    if (!event.detail || event.button || !(event.target instanceof Element)) return;
    const link = event.target.closest("a[href], .rsi-md-file");
    if (!link || !source(link)) return;
    const selection = doc.getSelection();
    if (event.detail > 1 || (selection && !selection.isCollapsed && selection.containsNode(link, true))) {
      event.preventDefault();
      event.stopPropagation();
    }
  }

  transcript.addEventListener("click", keepSelection, true);
  transcript.addEventListener("pointerup", inspectSelection);
  transcript.addEventListener("keyup", shifted);
  transcript.addEventListener("contextmenu", inspectSelection);

  return {
    quoteStrip,
    floatingAction,
    addQuote,
    showQuotes(next) {
      if (next === quotes) return;
      hideFloating();
      quotes = next;
      renderQuotes();
      onQuotesChange?.();
    },
    refreshLabels,
    dismiss:hideFloating,
    dispose() {
      hideFloating();
      transcript.removeEventListener("click", keepSelection, true);
      transcript.removeEventListener("pointerup", inspectSelection);
      transcript.removeEventListener("keyup", shifted);
      transcript.removeEventListener("contextmenu", inspectSelection);
      quoteStrip.remove();
    },
  };
}
