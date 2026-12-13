import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";

export const MAX_STAGED_QUOTES = 6;

export function serializePromptWithQuotes(quotes: readonly string[], promptText: string): string {
  const cleanedQuotes = quotes
    .map(q => q.trim())
    .filter(Boolean)
    .map(q => q.split(/\r?\n/).map(line => `> ${line}`).join("\n"));
  if (!cleanedQuotes.length) return promptText;
  const trimmedPrompt = promptText.trim();
  const prefix = cleanedQuotes.join("\n\n");
  return trimmedPrompt ? `${prefix}\n\n${trimmedPrompt}` : prefix;
}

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

export interface QuotePreviewController {
  readonly quoteStrip: HTMLDivElement;
  readonly floatingAction: HTMLButtonElement;
  getQuotes(): readonly string[];
  addQuote(text: string): void;
  clearQuotes(): void;
  refreshLabels(): void;
  dispose(): void;
}

export interface QuotePreviewOptions {
  doc: Document;
  stage: HTMLElement;
  transcript: HTMLElement;
  onQuotesChange?: () => void;
}

export function createQuotePreviewController(options: QuotePreviewOptions): QuotePreviewController {
  const { doc, stage, transcript, onQuotesChange } = options;
  const quotes: string[] = [];

  const quoteStrip = doc.createElement("div");
  quoteStrip.className = "rsi-composer-quotes";
  quoteStrip.hidden = true;

  const floatingAction = doc.createElement("button");
  floatingAction.type = "button";
  floatingAction.className = "rsi-quote-selection-btn";
  floatingAction.dataset.action = "quote-selection";
  floatingAction.hidden = true;

  let pendingSelectionText = "";

  function hideFloating(): void {
    pendingSelectionText = "";
    floatingAction.hidden = true;
    floatingAction.remove();
  }

  function renderQuotes(): void {
    quoteStrip.replaceChildren();
    for (let i = 0; i < quotes.length; i++) {
      const full = quotes[i]!;
      const chip = doc.createElement("div");
      chip.className = "rsi-quote-chip";
      chip.dataset.quotePreview = "true";
      chip.title = full;

      const text = doc.createElement("span");
      text.className = "rsi-quote-chip-text";
      text.textContent = full.replace(/\s+/g, " ");

      const removeBtn = doc.createElement("button");
      removeBtn.type = "button";
      removeBtn.className = "rsi-quote-chip-remove";
      removeBtn.dataset.action = "remove-quote";
      removeBtn.setAttribute("aria-label", t("composer.removeQuote"));
      removeBtn.append(icon(doc, "close"));
      const index = i;
      removeBtn.addEventListener("click", () => {
        quotes.splice(index, 1);
        renderQuotes();
        onQuotesChange?.();
      });

      chip.append(text, removeBtn);
      quoteStrip.append(chip);
    }
    quoteStrip.hidden = quotes.length === 0;
  }

  function refreshLabels(): void {
    floatingAction.textContent = t("composer.quoteAction");
    renderQuotes();
  }
  refreshLabels();

  function addQuote(raw: string): void {
    const trimmed = raw.trim();
    if (!trimmed || quotes.length >= MAX_STAGED_QUOTES) return;
    quotes.push(trimmed);
    renderQuotes();
    onQuotesChange?.();
  }

  function isInsideSource(node: Node | null): boolean {
    if (!node) return false;
    const el = node.nodeType === 1 ? (node as HTMLElement) : node.parentElement;
    if (!el || !transcript.contains(el)) return false;
    if (el.closest("button, input, textarea, select, [data-text-interaction-exclude]")) return false;
    return Boolean(el.closest("[data-text-interaction-source]"));
  }

  function inspectSelection(): void {
    const win = doc.defaultView ?? globalThis;
    const selection = typeof win.getSelection === "function" ? win.getSelection() : null;
    if (!selection || selection.isCollapsed || selection.rangeCount === 0) {
      hideFloating();
      return;
    }
    const text = selection.toString().trim();
    if (!text || !isInsideSource(selection.anchorNode) || !isInsideSource(selection.focusNode)) {
      hideFloating();
      return;
    }
    pendingSelectionText = text;
    floatingAction.textContent = t("composer.quoteAction");
    floatingAction.hidden = false;
    if (!floatingAction.isConnected) stage.append(floatingAction);

    const range = selection.getRangeAt(0);
    if (typeof range.getBoundingClientRect === "function" && typeof stage.getBoundingClientRect === "function") {
      const rect = range.getBoundingClientRect();
      const stageRect = stage.getBoundingClientRect();
      if (rect.width > 0 || rect.height > 0) {
        const centerX = rect.left - stageRect.left + rect.width / 2;
        const clampedX = Math.max(60, Math.min(Math.max(60, stageRect.width - 60), centerX));
        const aboveTop = rect.top - stageRect.top - 40;
        const top = aboveTop >= 8 ? aboveTop : Math.min(stageRect.height - 44, rect.bottom - stageRect.top + 8);
        floatingAction.style.left = `${Math.round(clampedX)}px`;
        floatingAction.style.top = `${Math.round(top)}px`;
      }
    }
  }

  floatingAction.addEventListener("pointerdown", event => {
    // Preserve active DOM selection so click can read & quote it cleanly.
    event.preventDefault();
  });

  floatingAction.addEventListener("click", () => {
    const text = pendingSelectionText;
    hideFloating();
    const win = doc.defaultView ?? globalThis;
    try {
      win.getSelection?.()?.removeAllRanges();
    } catch {
      // Ignore synthetic environments.
    }
    if (text) addQuote(text);
  });

  const onTranscriptPointerUp = () => inspectSelection();
  const onTranscriptKeyUp = (event: Event) => {
    const keyEvent = event as KeyboardEvent;
    if (keyEvent.shiftKey || keyEvent.key === "Shift") inspectSelection();
  };
  const onDocPointerDown = (event: Event) => {
    const target = event.target as Node | null;
    if (target && floatingAction.contains(target)) return;
    if (!floatingAction.hidden) hideFloating();
  };
  const onDocKeyDown = (event: Event) => {
    if ((event as KeyboardEvent).key === "Escape" && !floatingAction.hidden) {
      hideFloating();
    }
  };
  const onTranscriptScroll = () => {
    if (!floatingAction.hidden) hideFloating();
  };

  transcript.addEventListener("pointerup", onTranscriptPointerUp);
  transcript.addEventListener("keyup", onTranscriptKeyUp);
  transcript.addEventListener("scroll", onTranscriptScroll, { passive: true });
  doc.addEventListener("pointerdown", onDocPointerDown, true);
  doc.addEventListener("keydown", onDocKeyDown, true);

  return {
    quoteStrip,
    floatingAction,
    getQuotes: () => quotes,
    addQuote,
    clearQuotes() {
      if (quotes.length === 0) return;
      quotes.length = 0;
      renderQuotes();
      onQuotesChange?.();
    },
    refreshLabels,
    dispose() {
      transcript.removeEventListener("pointerup", onTranscriptPointerUp);
      transcript.removeEventListener("keyup", onTranscriptKeyUp);
      transcript.removeEventListener("scroll", onTranscriptScroll);
      doc.removeEventListener("pointerdown", onDocPointerDown, true);
      doc.removeEventListener("keydown", onDocKeyDown, true);
      floatingAction.remove();
      quoteStrip.remove();
    },
  };
}
