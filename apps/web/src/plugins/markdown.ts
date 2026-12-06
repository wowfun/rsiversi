import { t } from "../kernel/i18n.ts";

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

/** Reads a bounded prefix from the existing message, skipping code-block controls. */
export function renderedMarkdownPrefix(container: Element, limit: number): string {
  const walker = container.ownerDocument.createTreeWalker(container, NodeFilter.SHOW_TEXT);
  let previousBlock: Element | null = null;
  let text = "";
  for (let node = walker.nextNode(); node && text.length < limit; node = walker.nextNode()) {
    const block = node.parentElement?.closest("p, li, pre, h2, h3, h4, h5");
    if (!block) continue;
    if (previousBlock && previousBlock !== block) text += " ";
    text += (node as Text).substringData(0, limit - text.length);
    previousBlock = block;
  }
  return text;
}

function appendInlineTokens(parent: HTMLElement, text: string, doc: Document): void {
  const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\[([^\]]+)\]\(([^)]+)\))/g;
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
    } else if (match[2] !== undefined && match[3] !== undefined) {
      const safeHref = sanitizeLinkHref(match[3]);
      if (safeHref) {
        const a = doc.createElement("a");
        a.href = safeHref;
        a.target = "_blank";
        a.rel = "noopener noreferrer";
        a.textContent = match[2];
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
  onCopyCode?: (code: string) => void,
): void {
  container.replaceChildren();
  appendMarkdown(container, markdown, onCopyCode);
}

/** Keep completed blocks mounted while the current reply grows. */
export function streamMarkdown(container: HTMLElement, onCopyCode: (code: string) => void) {
  const tail = { offset: 0, after: null as ChildNode | null };
  let previous = "";
  return (markdown: string) => {
    if (markdown === previous) return;
    if (!markdown.startsWith(previous)) {
      tail.offset = 0;
      tail.after = null;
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
  container: HTMLElement, markdown: string, onCopyCode?: (code: string) => void,
  tail?: { offset: number; after: ChildNode | null },
) {
  const doc = container.ownerDocument;
  let inFence = false;
  let fenceLang = "";
  let fenceLines: string[] = [];
  let currentList: HTMLUListElement | null = null;

  const flushList = () => {
    if (currentList) {
      container.appendChild(currentList);
      currentList = null;
    }
  };

  for (let start = tail?.offset ?? 0; start <= markdown.length;) {
    if (tail && !inFence && !currentList) {
      tail.offset = start;
      tail.after = container.lastChild;
    }
    const lf = markdown.indexOf("\n", start);
    const end = lf < 0 ? markdown.length : lf;
    const line = markdown.slice(start, lf > start && markdown[lf - 1] === "\r" ? lf - 1 : end);
    start = end + 1;
    if (line.startsWith("```")) {
      flushList();
      if (!inFence) {
        inFence = true;
        fenceLang = line.slice(3).trim();
        fenceLines = [];
      } else {
        const block = doc.createElement("div");
        block.className = "rsi-md-codeblock";
        const bar = doc.createElement("div");
        bar.className = "rsi-md-codebar";
        const langSpan = doc.createElement("span");
        langSpan.textContent = fenceLang || "text";
        bar.appendChild(langSpan);

        const codeText = fenceLines.join("\n");
        if (onCopyCode) {
          const copyBtn = doc.createElement("button");
          copyBtn.type = "button";
          copyBtn.className = "rsi-btn-ghost rsi-copy-code";
          copyBtn.textContent = t("message.copyCode");
          copyBtn.addEventListener("click", () => onCopyCode(codeText));
          bar.appendChild(copyBtn);
        }
        const pre = doc.createElement("pre");
        const code = doc.createElement("code");
        code.textContent = codeText;
        pre.appendChild(code);
        block.append(bar, pre);
        container.appendChild(block);

        inFence = false;
        fenceLang = "";
        fenceLines = [];
      }
      continue;
    }

    if (inFence) {
      fenceLines.push(line);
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
    appendInlineTokens(p, line, doc);
    container.appendChild(p);
  }

  if (inFence && fenceLines.length > 0) {
    const pre = doc.createElement("pre");
    const code = doc.createElement("code");
    code.textContent = fenceLines.join("\n");
    pre.appendChild(code);
    container.appendChild(pre);
  }
  flushList();
}
