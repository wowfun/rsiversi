import { copyButton, type CopyText } from "../features/conversation/copy-button.ts";
import { failedImageLabel } from "../features/conversation/image-lightbox.ts";
import { t } from "../kernel/i18n.ts";
import { createFenceBlock, type FenceBlock } from "../primitives/syntax-highlight.ts";
import { createSiteGlyph } from "../primitives/site-glyph.ts";

/**
 * Safe DOM-constructed Markdown renderer for assistant & user messages.
 * Never assigns `innerHTML` from untrusted text; `<script>` and `javascript:` URLs are inert text.
 */

export function sanitizeLinkHref(rawHref: string): string | null {
  const trimmed = rawHref.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed, "https://example.invalid");
    if (
      (trimmed.startsWith("http://") ||
        trimmed.startsWith("https://") ||
        trimmed.startsWith("mailto:")) &&
      (parsed.protocol === "http:" || parsed.protocol === "https:" || parsed.protocol === "mailto:")
    ) {
      return trimmed;
    }
    return null;
  } catch {
    return null;
  }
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

/** Reads a bounded prefix from the existing message, skipping code-block controls. */
export function renderedMarkdownPrefix(container: Element, limit: number): string {
  const walker = container.ownerDocument.createTreeWalker(container, NodeFilter.SHOW_TEXT);
  let previousBlock: Element | null = null;
  let text = "";
  for (let node = walker.nextNode(); node && text.length < limit; node = walker.nextNode()) {
    const block = node.parentElement?.closest("p, li, th, td, pre, h2, h3, h4, h5");
    if (!block) continue;
    if (previousBlock && previousBlock !== block) text += " ";
    text += (node as Text).substringData(0, limit - text.length);
    previousBlock = block;
  }
  return text;
}

function replaceFailedImage(this: HTMLImageElement): void {
  const label = this.ownerDocument.createElement("span");
  label.className = "rsi-md-image-alt";
  label.textContent = failedImageLabel(this.alt);
  (this.closest(".rsi-md-image-btn") ?? this).replaceWith(label);
}

function markdownImage(doc: Document, src: string, alt: string): HTMLImageElement {
  const img = doc.createElement("img");
  img.className = "rsi-md-image";
  img.alt = alt;
  img.loading = "lazy";
  img.decoding = "async";
  img.referrerPolicy = "no-referrer";
  img.addEventListener("error", replaceFailedImage);
  img.src = src;
  return img;
}

function appendInlineTokens(parent: HTMLElement, text: string, doc: Document): void {
  const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\[!\[([^\]]*)\]\(([^)]+)\)\]\(([^)]+)\)|!\[([^\]]*)\]\(([^)]+)\)|\[([^\]]+)\]\(([^)]+)\))/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;

  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      parent.appendChild(doc.createTextNode(text.slice(lastIndex, match.index)));
    }
    const token = match[0];
    if (token.startsWith("`") && token.endsWith("`")) {
      const code = doc.createElement("code");
      code.className = "rsi-md-inline-code";
      code.textContent = token.slice(1, -1);
      parent.appendChild(code);
    } else if (token.startsWith("**") && token.endsWith("**")) {
      const strong = doc.createElement("strong");
      strong.textContent = token.slice(2, -2);
      parent.appendChild(strong);
    } else if (match[2] !== undefined && match[3] !== undefined && match[4] !== undefined) {
      const safeHref = sanitizeLinkHref(match[4]);
      const safeImg = sanitizeImageSrc(match[3]);
      if (safeHref && safeImg) {
        const a = doc.createElement("a");
        a.href = safeHref;
        a.target = "_blank";
        a.rel = "noopener noreferrer";
        a.append(markdownImage(doc, safeImg, match[2]));
        parent.appendChild(a);
      } else {
        parent.appendChild(doc.createTextNode(token));
      }
    } else if (match[5] !== undefined && match[6] !== undefined) {
      const safeImg = sanitizeImageSrc(match[6]);
      if (safeImg) {
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.className = "rsi-md-image-btn";
        btn.dataset.action = "open-lightbox";
        btn.setAttribute("aria-label", match[5] ? `${t("lightbox.open")}: ${match[5]}` : t("lightbox.open"));
        btn.append(markdownImage(doc, safeImg, match[5]));
        parent.appendChild(btn);
      } else {
        parent.appendChild(doc.createTextNode(token));
      }
    } else if (match[7] !== undefined && match[8] !== undefined) {
      const safeHref = sanitizeLinkHref(match[8]);
      if (safeHref) {
        const a = doc.createElement("a");
        a.href = safeHref;
        a.target = "_blank";
        a.rel = "noopener noreferrer";
        const glyph = createSiteGlyph(doc, { href: safeHref, size: 14 });
        if (glyph) a.append(glyph, doc.createTextNode(match[7]));
        else a.textContent = match[7];
        parent.appendChild(a);
      } else {
        parent.appendChild(doc.createTextNode(token));
      }
    }
    lastIndex = pattern.lastIndex;
  }
  if (lastIndex < text.length) {
    parent.appendChild(doc.createTextNode(text.slice(lastIndex)));
  }
}

export function renderSafeMarkdown(
  container: HTMLElement,
  markdown: string,
  onCopyCode?: CopyText,
): void {
  container.replaceChildren();
  appendMarkdown(container, markdown, onCopyCode);
}

interface OpenFence {
  block: FenceBlock;
  code: Text;
  start: number;
  read: number;
}

interface MarkdownTail {
  offset: number;
  after: ChildNode | null;
  fence?: OpenFence;
  headerStart?: number;
  table?: OpenTable;
}

interface OpenTable {
  body: HTMLTableSectionElement;
  align: string[];
  partialRow?: HTMLTableRowElement;
}

function tableCells(line: string, columns = Infinity): string[] {
  const source = line.trim();
  const cells: string[] = [];
  let start = source.startsWith("|") ? 1 : 0;
  for (let i = start; i < source.length; i++) {
    if (source[i] === "\\") i++;
    else if (source[i] === "|") {
      cells.push(source.slice(start, i).trim().replaceAll("\\|", "|"));
      if (cells.length === columns) return cells;
      start = i + 1;
    }
  }
  if (start < source.length || !cells.length) cells.push(source.slice(start).trim().replaceAll("\\|", "|"));
  return cells;
}

function tableRow(section: HTMLTableSectionElement, tag: "th" | "td", cells: string[], align: string[]) {
  const doc = section.ownerDocument;
  const row = section.insertRow();
  for (let i = 0; i < align.length; i++) {
    const cell = doc.createElement(tag);
    if (tag === "th") cell.scope = "col";
    if (align[i]) cell.className = "rsi-md-align-" + align[i];
    const text = cells[i];
    if (text) appendInlineTokens(cell, text, doc);
    row.append(cell);
  }
  return row;
}

function openTable(header: Element, source: string, delimiter: string): OpenTable | undefined {
  const markers = tableCells(delimiter);
  if (!markers.every(cell => /^:?-+:?$/.test(cell))) return;
  const cells = tableCells(source);
  if (cells.length !== markers.length) return;
  const align = markers.map(cell => {
    if (cell.startsWith(":")) return cell.endsWith(":") ? "center" : "left";
    return cell.endsWith(":") ? "right" : "";
  });
  const doc = header.ownerDocument;
  const wrapper = doc.createElement("div");
  wrapper.className = cells.length >= 4 ? "rsi-md-table rsi-md-table-wide" : "rsi-md-table";
  if (cells.length >= 4) wrapper.tabIndex = 0;
  const table = doc.createElement("table");
  tableRow(table.createTHead(), "th", cells, align);
  wrapper.append(table);
  header.replaceWith(wrapper);
  return { body: table.createTBody(), align };
}

function openFence(
  container: HTMLElement, language: string, start: number, onCopy?: CopyText,
): OpenFence {
  const doc = container.ownerDocument;
  const code = doc.createTextNode("");
  const block = createFenceBlock(doc, code, language);
  block.className = "rsi-md-codeblock";
  const bar = doc.createElement("div");
  bar.className = "rsi-md-codebar";
  const label = doc.createElement("span");
  label.textContent = language || "text";
  bar.append(label);

  if (onCopy) bar.append(copyButton(doc, "code", () => code.data, onCopy));
  const pre = doc.createElement("pre");
  const source = doc.createElement("code");
  source.append(code);
  pre.append(source);
  block.append(bar, pre);
  container.append(block);
  return { block, code, start, read: start };
}

/** Appends literal source. A closing fence can begin in the last three previously displayed characters. */
function extendFence(fence: OpenFence, markdown: string): number {
  const { code, start, read } = fence;
  const close = markdown.indexOf("\n```", Math.max(start - 1, read - 3));
  const beforeClose = markdown[close - 1] === "\r" ? close - 1 : close;
  const end = close < 0 ? markdown.length : Math.max(start, beforeClose);
  if (end < read) {
    const removed = markdown.slice(end, read).replaceAll("\r\n", "\n").length;
    code.deleteData(code.length - removed, removed);
    fence.block.highlight?.("");
  } else if (end > read) {
    // A CR displayed in the preceding update may now be the first half of CRLF.
    if (read > start && markdown[read - 1] === "\r" && markdown[read] === "\n") {
      code.deleteData(code.length - 1, 1);
    }
    const appended = markdown.slice(read, end).replaceAll("\r\n", "\n");
    code.appendData(appended);
    fence.block.highlight?.(appended);
  }
  fence.read = end;
  return close < 0 ? -1 : markdown.indexOf("\n", close + 1);
}

/** Keep completed blocks mounted while the current reply grows. */
export function streamMarkdown(container: HTMLElement, onCopyCode: CopyText) {
  const tail: MarkdownTail = { offset: 0, after: null };
  let previous = "";
  return (markdown: string) => {
    if (markdown === previous) return;
    if (!markdown.startsWith(previous)) {
      tail.offset = 0;
      tail.after = null;
      tail.fence = undefined;
      tail.table = undefined;
      tail.headerStart = undefined;
    }
    previous = markdown;
    if (tail.after) {
      while (container.lastChild !== tail.after) container.lastChild!.remove();
    } else {
      container.replaceChildren();
    }
    appendMarkdown(container, markdown, onCopyCode, tail);
  };
}

function appendMarkdown(
  container: HTMLElement, markdown: string, onCopyCode?: CopyText,
  tail?: MarkdownTail,
) {
  const doc = container.ownerDocument;
  let start = tail?.offset ?? 0;
  if (tail?.fence) {
    const end = extendFence(tail.fence, markdown);
    if (end < 0) return;
    start = end + 1;
    tail.fence = undefined;
  }
  let currentList: HTMLUListElement | null = null;
  let headerStart = tail?.headerStart;
  let table = tail?.table;
  table?.partialRow?.remove();

  const flushList = () => {
    if (currentList) {
      container.appendChild(currentList);
      currentList = null;
    }
  };

  while (start <= markdown.length) {
    if (tail && !currentList) {
      tail.offset = start;
      tail.after = container.lastChild;
      tail.headerStart = headerStart;
      tail.table = table;
    }
    const lineStart = start;
    const lf = markdown.indexOf("\n", start);
    const end = lf < 0 ? markdown.length : lf;
    const line = markdown.slice(start, lf > start && markdown[lf - 1] === "\r" ? lf - 1 : end);
    start = end + 1;
    if (table) {
      const content = line.trim();
      if (!content && lf < 0) break;
      if (content && !/^ {0,3}(?:```|~~~|#{1,6}(?:\s|$)|>|(?:[-*+]|1[.)])\s|(?:-\s*){3,}$|(?:\*\s*){3,}$|(?:_\s*){3,}$)/.test(line)) {
        const row = tableRow(table.body, "td", tableCells(line, table.align.length), table.align);
        table.partialRow = lf < 0 && tail ? row : undefined;
        continue;
      }
      table = undefined;
      if (tail && lf >= 0) tail.table = undefined;
    }
    if (headerStart !== undefined && /^[ \t]*[|:-][|:\- \t\r]*$/.test(line)) {
      const source = markdown.slice(headerStart, lineStart);
      if (line.includes("|") || line.includes(":") || source.includes("|")) {
        const header = container.lastElementChild!;
        const before = header.previousSibling;
        table = openTable(header, source, line);
        if (table) {
          if (tail && lf < 0) {
            // A partial delimiter can acquire another column and invalidate this table.
            tail.offset = headerStart;
            tail.after = before;
            tail.headerStart = undefined;
          }
          headerStart = undefined;
          continue;
        }
      }
    }
    const continued = headerStart !== undefined;
    headerStart = undefined;
    if (line.startsWith("```")) {
      flushList();
      if (lf < 0) break;
      const fence = openFence(container, line.slice(3).trim(), start, onCopyCode);
      const closedAt = extendFence(fence, markdown);
      if (closedAt < 0) {
        if (tail) {
          tail.fence = fence;
          tail.after = container.lastChild;
        }
        break;
      }
      start = closedAt + 1;
      continue;
    }

    if (!line.trim()) {
      flushList();
      continue;
    }

    const headingMatch = /^(#{1,4})\s+(.*)$/.exec(line);
    if (headingMatch) {
      flushList();
      const level = Math.min(4, headingMatch[1]?.length ?? 2);
      const h = doc.createElement(`h${level + 1}`);
      appendInlineTokens(h, headingMatch[2] ?? "", doc);
      container.appendChild(h);
      continue;
    }

    if (line.startsWith("- ") || line.startsWith("* ")) {
      if (!currentList) {
        currentList = doc.createElement("ul");
      }
      const li = doc.createElement("li");
      appendInlineTokens(li, line.slice(2), doc);
      currentList.appendChild(li);
      continue;
    }

    flushList();
    const p = doc.createElement("p");
    if (/^ {0,3}<\/?[A-Za-z][\w-]*(?:\s[^>]*)?\/?>/.test(line)) {
      p.className = "rsi-md-literal";
      p.textContent = line;
    } else {
      if (continued) p.className = "rsi-md-continuation";
      appendInlineTokens(p, line, doc);
      headerStart = lineStart;
    }
    container.appendChild(p);
  }

  flushList();
}
