import type { MarkedToken, Token, Tokens } from "marked";
import type { AppendCursor } from "../models/model-live.ts";
import { fileLocation, workspaceLink } from "../features/files/file-path.ts";
import { copyButton, type CopyText } from "../primitives/copy-button.ts";
import { failedImageLabel } from "../features/conversation/image-lightbox.ts";
import { icon } from "../primitives/icon.ts";
import { t } from "../kernel/i18n.ts";
import { createFenceBlock, type FenceBlock } from "../primitives/syntax-highlight.ts";
import { isPlainSingleLineProse, textToken } from "./markdown-prose.ts";

let grammarModCache: typeof import("./markdown-grammar.ts") | undefined;
let grammarModPromise: Promise<typeof import("./markdown-grammar.ts")> | undefined;

export function loadMarkdownGrammar() {
  return (grammarModPromise ??= import("./markdown-grammar.ts").then(mod => {
    grammarModCache = mod;
    return mod;
  }));
}

/**
 * Safe DOM-constructed Markdown renderer for assistant & user messages.
 * Never assigns `innerHTML` from untrusted text; `<script>` and `javascript:` URLs are inert text.
 */

function webAddress(text: string) {
  return /^https?:\/\//i.test(text) && URL.canParse(text);
}

export function sanitizeLinkHref(rawHref: string): string | null {
  const href = rawHref.trim();
  return webAddress(href) || (/^mailto:/i.test(href) && URL.canParse(href)) ? href : null;
}

export function sanitizeImageSrc(rawSrc: string): string | null {
  const trimmed = rawSrc.trim();
  if (!trimmed) return null;
  if (trimmed.startsWith("/") && !trimmed.startsWith("//")) {
    return trimmed;
  }
  if (/^data:image\/(?:png|jpe?g|gif|webp|avif);base64,[A-Za-z0-9+/=]+$/i.test(trimmed)) {
    return trimmed;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol === "http:" || parsed.protocol === "https:" || parsed.protocol === "blob:") {
      return trimmed;
    }
    return null;
  } catch {
    return null;
  }
}

function replaceFailedImage(this: HTMLImageElement): void {
  const label = this.ownerDocument.createElement("span");
  label.className = "rsi-md-image-alt";
  label.textContent = failedImageLabel(this.alt);
  (this.closest(".rsi-md-image-btn") ?? this).replaceWith(label);
}

function markdownImage(doc: Document, src: string | null, alt: string): HTMLImageElement {
  const img = doc.createElement("img");
  img.className = "rsi-md-image";
  img.alt = alt;
  img.loading = "lazy";
  img.decoding = "async";
  img.referrerPolicy = "no-referrer";
  img.addEventListener("error", replaceFailedImage);
  if (src) img.src = src;
  return img;
}


function copyKatexAsTex(event: ClipboardEvent) {
  if (event.defaultPrevented || !event.clipboardData) return;
  const root = event.currentTarget as HTMLElement;
  const doc = root.ownerDocument;
  const selection = doc.getSelection();
  if (!selection || selection.isCollapsed || selection.rangeCount !== 1) return;
  const original = selection.getRangeAt(0);
  if (!root.contains(original.commonAncestorContainer)) return;
  const range = original.cloneRange();
  const outer = (node: Node) => (node.nodeType === 1 ? node as Element : node.parentElement)
    ?.closest(".rsi-math, .rsi-math-display");
  const start = outer(range.startContainer);
  const end = outer(range.endContainer);
  if (start) range.setStartBefore(start);
  if (end) range.setEndAfter(end);
  const part = range.cloneContents();
  const formulas = part.querySelectorAll('annotation[encoding="application/x-tex"]');
  if (!formulas.length) return;
  for (const annotation of formulas) {
    const math = outer(annotation);
    if (!math) continue;
    const delimiter = math.classList.contains("rsi-math-display") ? "$$" : "$";
    math.replaceWith(delimiter + annotation.textContent.trim() + delimiter);
  }
  const clipboard = doc.createElement("div");
  clipboard.className = "rsi-markdown-copy";
  clipboard.append(part);
  root.append(clipboard);
  try {
    event.clipboardData.setData("text/plain", clipboard.innerText);
    event.clipboardData.setData("text/html", clipboard.innerHTML);
    event.preventDefault();
  } finally {
    clipboard.remove();
  }
}

function formula(doc: Document, source: string, raw: string, display: boolean, view: Rendering) {
  view.math = true;
  const el = doc.createElement("span");
  el.className = display ? "rsi-math-display" : "rsi-math";
  el.textContent = raw;
  void import("katex").then(({default:katex}) => {
    if (!el.isConnected) return;
    // Build separately because render() clears its target before parsing.
    const container = doc.createElement("span");
    katex.render(source, container, {output:"mathml", displayMode:display, trust:false, throwOnError:true});
    el.replaceChildren(...container.childNodes);
  }).catch(() => { /* The original TeX remains readable when typesetting fails. */ });
  return el;
}

export interface MarkdownFiles {
  readonly root?: string;
  image?(path:string):Promise<string> | undefined;
  readonly mentions?:ReadonlyMap<string, string | null>;
  open(path: string, line?: number): void;
}

export interface MarkdownStream {
  (markdown: string, cursor?: AppendCursor, running?: boolean): void;
  open?: FenceBlock;
  fences?: {
    reset(): void;
    render(block: FenceBlock, open: boolean): void;
    finish(): void;
  };
}

interface Footnote {
  tokens: Token[];
  number?: number;
  references: number;
}

interface Rendering {
  math?: boolean;
  notes?: {byId: Map<string, Footnote>; order: Footnote[]};
  copy?: CopyText;
  files?: MarkdownFiles;
  stream?: MarkdownStream;
}

function decoded(text: string): string {
  return text.includes("&") && grammarModCache ? grammarModCache.decodeHtmlEntities(text) : text;
}

function image(doc: Document, token: Tokens.Image, linked: boolean, files?:MarkdownFiles) {
  const href = decoded(token.href);
  const local = files?.image?.(href);
  const src = local ? null : sanitizeImageSrc(href);
  if (!src && !local) return token.raw;
  const alt = decoded(token.text);
  const img = markdownImage(doc, src, alt);
  if (local) void local.then(url => { img.src = url; }, () => replaceFailedImage.call(img));
  if (token.title) img.title = decoded(token.title);
  if (linked) return img;
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-md-image-btn";
  button.dataset.action = "open-lightbox";
  button.setAttribute("aria-label", alt ? t("lightbox.open") + ": " + alt : t("lightbox.open"));
  button.append(img);
  return button;
}

let siteGlyphs: Promise<typeof import("../primitives/site-glyph.ts")> | undefined;

function anchor(doc: Document, href: string, previous?: HTMLElement, image = false) {
  const a = previous?.tagName === "A" && previous.getAttribute("href") === href
    ? previous as HTMLAnchorElement : doc.createElement("a");
  if (a !== previous) a.href = href;
  if (a.draggable !== image) a.draggable = image;
  if (/^mailto:/i.test(href)) return a;
  if (a !== previous) {
    a.target = "_blank";
    a.rel = "noopener noreferrer";
  }
  if (image) {
    if (a.firstElementChild?.hasAttribute("data-site-glyph")) a.firstElementChild.remove();
  } else if (a !== previous || a.querySelector("img, .rsi-md-image-alt")) {
    const key = grammarModCache!.resolveSiteGlyphKey(a.hostname);
    if (key) {
      siteGlyphs ??= import("../primitives/site-glyph.ts");
      void siteGlyphs.then(({ createSiteGlyph }) => {
        // A reference can resolve to an image while the glyph module loads.
        if (a.querySelector("[data-site-glyph], img, .rsi-md-image-alt")) return;
        a.prepend(createSiteGlyph(doc, key));
      }, () => {});
    }
  }
  return a;
}

function link(doc: Document, token: Tokens.Link, view: Rendering, previous?: HTMLElement) {
  const destination = decoded(token.href);
  const href = sanitizeLinkHref(destination);
  let node: HTMLElement;
  let start = 0;
  if (href) {
    node = anchor(doc, href, previous, token.tokens.some(part => part.type === "image"));
    if (node === previous && !token.title) node.removeAttribute("title");
    if (node.firstElementChild?.hasAttribute("data-site-glyph")) start = 1;
  } else {
    const files = view.files;
    const file = files && workspaceLink(destination, files.root);
    if (!file) return token.raw;
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-md-file";
    button.title = destination;
    button.dataset.markdownHref = destination;
    button.onclick = () => files.open(file.path, file.line);
    node = button;
  }
  if (token.title) {
    const title = decoded(token.title);
    if (node.title !== title) node.title = title;
  }
  content(node, token.tokens, view, undefined, true, start);
  return node;
}

// A closing delimiter can turn the end of a text run into markup.
// Replacing all the data would collapse selections in the unchanged prefix.
function replaceSuffix(node: Text, prior: string, value: string) {
  let prefix = 0;
  while (prefix < value.length && value.charCodeAt(prefix) === prior.charCodeAt(prefix)) prefix++;
  node.replaceData(prefix, prior.length - prefix, value.slice(prefix));
}

function fenceState(raw: string) {
  const opening = /^ {0,3}(`{3,}|~{3,})[^\n]*\n/.exec(raw)?.[1];
  if (!opening) return;
  const closing = /\n {0,3}(`{3,}|~{3,})[ \t]*\n*\r?$/.exec(raw)?.[1];
  return closing?.startsWith(opening) ? "closed" : "open";
}

function fence(doc: Document, token: Tokens.Code, view: Rendering, node?: HTMLElement) {
  const language = token.lang ?? "";
  const state = fenceState(token.raw);
  const open = state === "open";
  // Marked keeps the final line ending only after a blank line. While
  // streaming it belongs to the code until a closing delimiter arrives.
  let text = token.text;
  if (state === "closed") {
    if (text.endsWith("\n")) text = text.slice(0, -1);
  } else if (token.raw.endsWith("\r") && token.raw.includes("\n")) {
    text = (text.endsWith("\n") ? text.slice(0, -1) : text) + "\r";
  } else if (open && text && !text.endsWith("\n") && token.raw.endsWith("\n")) {
    text += "\n";
  }
  if (!view.stream && /^(?:math|tex|latex)$/i.test(language)) {
    return formula(doc, text, token.raw, true, view);
  }
  let block = node && "codeInfo" in node && node.codeInfo === language ? node as FenceBlock : undefined;
  if (block) {
    const code = block.source;
    const prior = code.data;
    if (text !== prior) {
      if (text.startsWith(prior)) {
        const appended = text.slice(prior.length);
        code.appendData(appended);
        block.highlight?.(appended);
      } else if (view.stream || (state === "closed" && prior.startsWith(text) && /^\r?\n? {0,3}[`~]*[ \t]*$/.test(prior.slice(text.length)))) {
        // A closing fence can arrive across chunks after its newline or first markers.
        replaceSuffix(code, prior, text);
        block.highlight?.("");
      } else {
        block = undefined;
      }
    }
  }
  if (!block) {
    const code = doc.createTextNode(text);
    block = createFenceBlock(doc, code, language);
    block.className = "rsi-md-codeblock";
    const bar = doc.createElement("div");
    bar.className = "rsi-md-codebar";
    const label = doc.createElement("span");
    label.textContent = language || "text";
    bar.append(label);
    if (view.copy) bar.append(copyButton(doc, "code", () => code.data, view.copy));
    const pre = doc.createElement("pre");
    const wrap = doc.createElement("button");
    wrap.type = "button";
    wrap.className = "rsi-btn-ghost rsi-code-wrap";
    wrap.title = t("review.wrap");
    wrap.setAttribute("aria-label", wrap.title);
    wrap.setAttribute("aria-pressed", "true");
    wrap.append(icon(doc, "wrap"));
    wrap.onclick = () => {
      const nowrap = pre.classList.toggle("is-nowrap");
      wrap.setAttribute("aria-pressed", String(!nowrap));
      if (nowrap) pre.tabIndex = 0;
      else pre.removeAttribute("tabindex");
    };
    bar.append(wrap);
    const source = doc.createElement("code");
    source.append(code);
    pre.append(source);
    block.append(bar, pre);
  }
  if (view.stream) {
    view.stream.open = open ? block : undefined;
    view.stream.fences?.render(block, open);
  }
  return block;
}

function table(doc: Document, token: Tokens.Table, view: Rendering, previous?: HTMLElement, before?: Tokens.Table) {
  const wrapper = previous ?? doc.createElement("div");
  const grid = previous?.firstElementChild as HTMLTableElement ?? doc.createElement("table");
  if (!previous) {
    const wide = token.header.length >= 4;
    wrapper.className = wide ? "rsi-md-table rsi-md-table-wide" : "rsi-md-table";
    if (wide) wrapper.tabIndex = 0;
    wrapper.append(grid);
  }

  function row(section: HTMLTableSectionElement, cells: Tokens.TableCell[]) {
    const tr = section.insertRow();
    for (const cell of cells) {
      const td = doc.createElement(cell.header ? "th" : "td");
      if (cell.header) td.scope = "col";
      if (cell.align) td.className = "rsi-md-align-" + cell.align;
      content(td, cell.tokens, view);
      tr.append(td);
    }
  }
  if (!previous) row(grid.createTHead(), token.header);
  const body = previous ? grid.tBodies[0]! : grid.createTBody();
  const stable = before ? Math.max(0, before.rows.length - (before.raw.endsWith("\n") ? 0 : 1)) : 0;
  while (body.childElementCount > stable) body.lastChild!.remove();
  for (let i = stable; i < token.rows.length; i++) row(body, token.rows[i]!);
  return wrapper;
}

type MarkdownToken = MarkedToken | {type:"footnote-reference"; raw:string; id:string} | {type:"math"; raw:string; text:string; display:boolean};

// Marked wraps a tight paragraph in a text token. Most items are a single such run.
function listChildren({loose, tokens}: Tokens.ListItem) {
  if (loose) return tokens;
  if (tokens.length === 1) {
    const only = tokens[0]!;
    return only.type === "text" && only.tokens ? only.tokens : tokens;
  }
  return tokens.flatMap(t => t.type === "text" && t.tokens ? t.tokens : t);
}

function element(doc: Document, token: MarkdownToken, view: Rendering, linked: boolean, old?: MarkdownToken, node?: HTMLElement): Node | string {
  const previous = !old || old.type === token.type ? node : undefined;
  switch (token.type) {
    case "footnote-reference": {
      const note = view.notes?.byId.get(token.id);
      if (!note) return token.raw;
      note.number ??= view.notes!.order.push(note);
      note.references++;
      const sup = doc.createElement("sup");
      sup.textContent = String(note.number);
      return sup;
    }
    case "math": return formula(doc, token.text, token.raw, token.display, view);
    case "code": return fence(doc, token, view, node);
    case "codespan": {
      if (!linked && previous?.tagName === "CODE" && previous.firstElementChild?.getAttribute("href") === token.text) {
        return previous;
      }
      const code = doc.createElement("code");
      code.className = "rsi-md-inline-code";
      if (!linked && webAddress(token.text) && !/\s/.test(token.text)) {
        const address = anchor(doc, token.text);
        address.textContent = token.text;
        code.append(address);
        return code;
      }
      code.textContent = token.text;
      const mentions = view.files?.mentions;
      if (linked || !mentions?.size) return code;
      const file = mentions.has(token.text) ? {path:token.text} : fileLocation(token.text);
      const path = mentions.get(file.path);
      if (!path) return code;
      const button = doc.createElement("button");
      button.type = "button";
      button.title = path;
      button.className = "rsi-md-file";
      button.setAttribute("aria-label", t("files.previewDelivery", {name:path}));
      button.onclick = () => view.files!.open(path, file.line);
      button.append(code);
      return button;
    }
    case "link": return link(doc, token, view, previous);
    case "image": return image(doc, token, linked, view.files);
    case "checkbox": {
      if (previous?.tagName === "INPUT" && (previous as HTMLInputElement).checked === token.checked) return previous;
      const box = doc.createElement("input");
      box.type = "checkbox";
      box.disabled = true;
      box.checked = token.checked;
      box.setAttribute("aria-label", t("message.taskStatus"));
      return box;
    }
    case "table": {
      const prior = old?.type === "table" && token.align.every((value: string | null, i: number) =>
        old.align[i] === value) && old.align.length === token.align.length ? old : undefined;
      return table(doc, token, view, prior && previous, prior);
    }
    case "html":
      if (token.block) {
        const p = doc.createElement("p");
        p.className = "rsi-md-literal";
        p.textContent = token.text;
        return p;
      }
      return token.text;
    case "hr": case "br": return doc.createElement(token.type);
    case "escape": return token.text;
    case "text":
      if (!token.tokens) return decoded(token.text);
  }
  const tag = token.type === "list" ? token.ordered ? "ol" : "ul"
    : token.type === "list_item" ? "li" : token.type === "text" ? "span"
    : token.type === "heading" ? "h" + Math.min(6, token.depth + 1)
    : token.type === "paragraph" ? "p" : token.type;
  const reuse = previous?.tagName === tag.toUpperCase() && previous.className !== "rsi-md-literal";
  const el = reuse ? previous : doc.createElement(tag);
  if (token.type === "list_item") {
    el.classList.toggle("rsi-task-item", token.task);
    const prior = reuse && old?.type === "list_item" && old.loose === token.loose ? listChildren(old) : undefined;
    content(el, listChildren(token), view, prior, linked);
  } else if (token.type === "list") {
    // Settlement can reuse the list without the stream's previous tokens.
    const prior = reuse && old?.type === "list" ? old : undefined;
    if (token.ordered) {
      const start = prior?.start ?? (reuse ? (el as HTMLOListElement).start : 1);
      if (token.start !== start) {
        if (token.start === 1) el.removeAttribute("start");
        else el.setAttribute("start", String(token.start));
      }
    }
    const wasLoose = prior?.loose ?? (reuse && el.hasAttribute("data-loose"));
    if (wasLoose !== token.loose) {
      if (token.loose) el.setAttribute("data-loose", "");
      else el.removeAttribute("data-loose");
      if (reuse) syncListParagraphs(el, token.items);
    }
    content(el, token.items, view, prior?.items);
  } else if ("tokens" in token && token.tokens) {
    content(el, token.tokens, view, reuse && old && "tokens" in old ? old.tokens : undefined, linked);
  }
  return el;
}

function hasNode(token: Token) {
  return token.type !== "space" && token.type !== "def" && token.type !== "footnote";
}

function moveInline(parent: Element, child: ChildNode, before: ChildNode | null) {
  if (parent.moveBefore) parent.moveBefore(child, before);
  else parent.insertBefore(child, before);
}

// A blank line can change paragraph structure throughout a list. Keep
// existing inline nodes and leave following blocks in place.
function syncListParagraphs(list: HTMLElement, items: Tokens.ListItem[]) {
  const doc = list.ownerDocument;
  const active = doc.activeElement as HTMLElement | null;
  // Even an atomic move can collapse a selection. Read it once before any
  // writes, since reading an empty selection can trigger synchronous layout.
  const selection = doc.getSelection();
  const anchor = selection?.anchorNode;
  const end = selection?.focusNode;
  const startOffset = selection?.anchorOffset ?? 0;
  const endOffset = selection?.focusOffset ?? 0;
  const entries = list.children;
  for (let i = 0; i < entries.length && i < items.length; i++) {
    const item = entries[i]!;
    let index = 0;
    for (const part of items[i]!.tokens) {
      if (!hasNode(part)) continue;
      const first = item.childNodes[index];
      if (!first) break;
      index += part.type === "text" && part.tokens ? part.tokens.length : 1;
      const paragraph = (first as Element).tagName === "P";
      if (part.type === "paragraph" && !paragraph) {
        const p = doc.createElement("p");
        item.insertBefore(p, first);
        for (let n = part.tokens!.length; n && p.nextSibling; n--) moveInline(p, p.nextSibling, null);
      } else if (paragraph && (part.type === "text" || part.type === "checkbox")) {
        while (first.firstChild) moveInline(item, first.firstChild, first);
        first.remove();
      }
    }
  }
  if (active && active !== doc.activeElement && list.contains(active)) active.focus({preventScroll:true});
  if (selection && anchor?.nodeType === 3 && end?.nodeType === 3 && (list.contains(anchor) || list.contains(end))) {
    selection.setBaseAndExtent(anchor, startOffset, end, endOffset);
  }
}

/** Only the changing branch has previous tokens. Completed siblings keep their DOM and focus. */
function content(
  parent: HTMLElement, tokens: Token[], view: Rendering, before?: Token[], linked = false,
  index = 0,
) {
  const doc = parent.ownerDocument;
  let batch: DocumentFragment | undefined;
  const children = parent.firstChild ? parent.childNodes : undefined;
  let prior = 0;
  for (let tIdx = 0; tIdx < tokens.length; tIdx++) {
    const token = tokens[tIdx]!;
    if (!hasNode(token)) continue;
    while (before?.[prior]?.type === "space" || before?.[prior]?.type === "def") prior++;
    const old = before?.[prior++];
    const current = children?.[index];
    index++;
    if (old?.type === token.type && old.raw === token.raw) continue;
    if (current?.nodeType === 3 && token.type === "text" && !token.tokens) {
      const node = current as Text;
      const value = decoded(token.text);
      const prior = node.data;
      if (value === prior) continue;
      if (value.startsWith(prior)) node.appendData(value.slice(prior.length));
      else replaceSuffix(node, prior, value);
      continue;
    }
    const next = element(doc, token as MarkdownToken, view, linked,
      old as MarkdownToken | undefined, current as HTMLElement);
    if (token.type === "image" && typeof next !== "string" && !linked &&
        (!tIdx || tokens[tIdx-1]!.type === "br" || /\n\s*$/.test(tokens[tIdx-1]!.raw)) &&
        (tIdx+1 === tokens.length || tokens[tIdx+1]!.type === "br" || /^\s*\n/.test(tokens[tIdx+1]!.raw))) {
      (next as HTMLElement).classList.add("rsi-md-image-line");
    }
    if (!current) {
      if (!batch && tokens.length - tIdx > 4 && typeof doc.createDocumentFragment === "function") {
        batch = doc.createDocumentFragment();
      }
      (batch ?? parent).append(next);
    } else if (current !== next) {
      current.replaceWith(next);
    }
  }
  if (batch) parent.append(batch);
  else if (children) while (children.length > index) parent.lastChild!.remove();
}

function parse(source: string, streaming: boolean, plain = isPlainSingleLineProse(source)): Token[] {
  // A single prose line is by far the most common message.
  if (plain || !grammarModCache) {
    return [{type:"paragraph", raw:source, text:source, tokens:[textToken(source)]}];
  }
  try {
    const tokens = grammarModCache.lexMarkdown(source, streaming);
    // A terminal CR can still be the first byte of a split CRLF.
    const tail = tokens.at(-1);
    if (source.endsWith("\r") && tail?.type === "code" && tail.raw.endsWith("\n")) {
      tail.raw = tail.raw.slice(0, -1) + "\r";
    }
    return tokens;
  } catch (error) {
    if (!(error instanceof RangeError)) throw error;
    // Pathologically deep nesting can exhaust the lexer stack.
    return [{type:"html", block:true, raw:source, text:source}];
  }
}

/** A settled reply may need the full grammar even when its text has not changed. */
export function needsSettledMarkdown(text: string): boolean {
  const dollar = text.indexOf("$");
  return (!grammarModCache && !isPlainSingleLineProse(text)) ||
    (dollar >= 0 && text.indexOf("$", dollar + 1) >= 0) || text.includes("[^") || text.includes("]:") ||
    /^ {0,3}(?:`{3,}|~{3,})[ \t]*(?:math|tex|latex)\s*$/im.test(text);
}

export function renderSafeMarkdown(
  container: HTMLElement, markdown: string, copy?: CopyText, files?: MarkdownFiles,
  mode: "replace" | "settle" = "replace",
): Promise<HTMLElement | undefined> | void {
  if (!markdown) {
    container.replaceChildren();
    return;
  }
  if (!grammarModCache && !isPlainSingleLineProse(markdown)) {
    const fallback = container.ownerDocument.createElement("p");
    fallback.textContent = markdown;
    container.replaceChildren(fallback);
    return loadMarkdownGrammar().then(() => {
      if (container.firstChild !== fallback) return;
      renderSafeMarkdown(container, markdown, copy, files);
      return container;
    });
  }
  const tokens = parse(markdown, false);
  const view: Rendering = {copy, files};
  if (markdown.includes("[^")) {
    for (const token of tokens) {
      if (token.type !== "footnote") continue;
      const notes = view.notes ??= {byId:new Map(), order:[]};
      if (!notes.byId.has(token.id)) notes.byId.set(token.id, {tokens:token.tokens!, references:0});
    }
  }
  if (mode === "replace" && container.firstChild) container.replaceChildren();
  content(container, tokens, view);
  if (view.math) container.addEventListener("copy", copyKatexAsTex);
  if (view.notes?.order.length) {
    const doc = container.ownerDocument;
    const list = doc.createElement("ol");
    list.className = "rsi-footnotes";
    for (const note of view.notes.order) {
      const li = doc.createElement("li");
      content(li, note.tokens, view);
      const tail = li.lastElementChild?.tagName === "P" ? li.lastElementChild : li;
      for (let count = 1; count <= note.references; count++) {
        tail.append(" ↩");
        if (count > 1) {
          const sup = doc.createElement("sup");
          sup.textContent = String(count);
          tail.append(sup);
        }
      }
      list.append(li);
    }
    container.append(list);
  }
}

/** Lex the growing tail. Resolve references across settled blocks once at the end. */
export function streamMarkdown(container: HTMLElement, copy?: CopyText, files?: MarkdownFiles) {
  let offset = 0;
  let before: Token[] | undefined;
  let retained = 0;
  let previous = "";
  let prior: AppendCursor | undefined;
  let wasRunning = true;
  let fallback: HTMLElement | undefined;
  let prose: Text | undefined;
  let proseStart = 0;
  const stream: MarkdownStream = (markdown, cursor, running = true) => {
    const same = markdown === previous;
    const settle = !running && (wasRunning || !same) && needsSettledMarkdown(markdown);
    wasRunning = running;
    if (same && !settle) {
      prior = cursor;
      return;
    }
    if (settle) {
      prose = undefined;
      fallback = undefined;
      previous = markdown;
      prior = undefined;
      renderSafeMarkdown(container, markdown, copy, files, "settle");
      return;
    }
    const append = prior !== undefined && cursor === prior && markdown.length > previous.length;
    const from = previous.length;
    prior = cursor;
    previous = markdown;
    if (append && prose) {
      if (isPlainSingleLineProse(markdown.slice(proseStart), from - proseStart)) {
        prose.appendData(markdown.slice(from));
        return;
      }
      // Direct appends grow the text node beyond the last parsed paragraph.
      before?.pop();
    }
    prose = undefined;
    if (!grammarModCache && ((append && fallback) || !isPlainSingleLineProse(markdown))) {
      if (!fallback) {
        // Without the grammar, even a previously rendered answer is a single paragraph.
        fallback = append && from ? container.firstChild as HTMLElement : container.ownerDocument.createElement("p");
        if (fallback !== container.firstChild) container.replaceChildren(fallback);
        before = undefined;
        retained = 1;
        void loadMarkdownGrammar().then(() => {
          if (!fallback || container.firstChild !== fallback) return;
          fallback = undefined;
          renderTail();
        });
      }
      if (append && from) (fallback.firstChild as Text).appendData(markdown.slice(from));
      else fallback.textContent = markdown;
      return;
    }
    fallback = undefined;
    if (append && stream.open) {
      const tail = before?.at(-1);
      // Direct growth requires a final top-level fence with no indent to strip.
      // Include the preceding character for a split closing line or CRLF.
      if (tail?.type === "code" && tail.raw[0] !== " " &&
          !/\r|(?:^[ `~]|\n) {0,3}[`~]+[ \t]*(?:\n|$)/.test(markdown.slice(from - 1))) {
        const delta = markdown.slice(from);
        const block = stream.open;
        block.source.appendData(delta);
        block.highlight?.(delta);
        stream.fences?.render(block, true);
        return;
      }
    }
    if (!append) {
      stream.fences?.reset();
      stream.open = undefined;
      container.replaceChildren();
      offset = 0;
      before = undefined;
      retained = 0;
      if (!markdown) return;
    }
    renderTail();
  };

  function renderTail() {
    const source = previous.slice(offset);
    const plain = isPlainSingleLineProse(source);
    const tokens = parse(source, true, plain);
    content(container, tokens, {stream, copy, files}, before, false, container.childNodes.length - retained);
    const tail = tokens.at(-1);
    if (stream.open && tail?.type !== "code") {
      // A list or quote can end without an explicit closing fence.
      let end: Node | null = stream.open;
      while (end && end !== container && !end.nextSibling) end = end.parentNode;
      if (end !== container) {
        stream.open = undefined;
        stream.fences?.finish();
      }
    }
    if (tail?.type === "paragraph" && (plain || isPlainSingleLineProse(tail.raw))) {
      // List markers are relative to this line. Keep the usual parser context
      // in case the next append turns it into a list, link or other markup.
      proseStart = previous.length - tail.raw.length;
      prose = container.lastChild!.firstChild as Text;
    }
    if (plain && !offset) {
      retained = 1;
      before = undefined;
      return;
    }
    // A bare # can become a heading or continue the preceding table or list.
    let end = tokens.length;
    retained = 0;
    while (end && retained < 2) {
      const token = tokens[--end]!;
      if (hasNode(token)) retained++;
    }
    // A bare list marker next to a possible table delimiter can still
    // belong to a multiline setext heading. Keep that paragraph together.
    const first = tokens[end];
    if (end && tokens[end - 1]!.type === "paragraph" && first?.type === "list" &&
        first.items.length === 1 && first.items[0]!.text === "") {
      end--;
      retained++;
    }
    before = tokens.slice(end);
    if (!end) return;
    // Marked omits duplicate definitions. Locate the remaining blocks
    // from the end instead of summing the lengths of completed blocks.
    const normalized = source.includes("\r") ? source.replace(/\r\n?/g, "\n") : source;
    let start = normalized.length;
    const definitions = normalized.includes("]:");
    for (let i = before.length - 1; i >= 0; i--) {
      const raw = before[i]!.raw;
      start -= raw.length;
      if (definitions) start = normalized.lastIndexOf(raw.replace(/\r$/, "\n"), start);
    }
    if (normalized !== source) {
      for (let i = 0; i < start; i++) if (source[i] === "\r" && source[i + 1] === "\n") start++;
    }
    offset += start;
  }
  return stream;
}
