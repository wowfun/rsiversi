/** Read a selected run on demand. Do not clone the transcript, move the selection or read hidden controls. */
export function rangeToMarkdown(range: Range): string {
  const common = range.commonAncestorContainer;
  const parent = common.nodeType === 1 ? common as Element : common.parentElement!;
  const source = parent.closest("[data-text-interaction-source]");
  if (!source) {
    // A selection can span several replies. Their controls, toolbars and the gaps are not message text.
    const parts: string[] = [];
    for (const el of parent.querySelectorAll("[data-text-interaction-source]")) {
      if (range.intersectsNode(el)) parts.push(render(el).trim());
    }
    return parts.join("\n\n").trim();
  }
  return render(source).trim();

  function render(node: Node, whole = false): string {
    if (node.nodeType === 3) {
      if (whole) return (node as Text).data;
      return (node as Text).data.slice(node === range.startContainer ? range.startOffset : 0,
        node === range.endContainer ? range.endOffset : undefined);
    }
    if (node.nodeType !== 1) return "";
    const el = node as Element;
    if (el.matches(quoteExclusions)) return "";
    if (el.matches(".rsi-math, .rsi-math-display")) {
      const tex = el.querySelector('annotation[encoding="application/x-tex"]')?.textContent.trim();
      if (!tex) return el.textContent;
      return el.classList.contains("rsi-math-display") ? "$$\n" + tex + "\n$$\n\n" : "$" + tex + "$";
    }
    if (el.tagName === "BR") return "  \n";
    if (el.tagName === "HR") return "---\n\n";
    if (el.tagName === "IMG") return el.getAttribute("alt") ?? "";
    let body = "";
    for (const child of el.childNodes) {
      if (whole || range.intersectsNode(child)) body += render(child, whole);
    }
    if (!body) return "";
    switch (el.tagName) {
      case "P": return body + "\n\n";
      case "STRONG": case "B": return wrap(body,"**");
      case "EM": case "I": return wrap(body,"*");
      case "DEL": case "S": return wrap(body,"~~");
      case "A": case "BUTTON": {
        // Expand an intersecting label, never a boundary just touching its edge.
        if (!body.trim()) return body;
        if (!whole && (el.contains(range.startContainer) || el.contains(range.endContainer))) {
          return render(el, true);
        }
        if (el.parentElement?.tagName === "CODE") return body;
        const href = el.getAttribute(el.tagName === "A" ? "href" : "data-markdown-href");
        if (!href) return body;
        const destination = /\s/u.test(href) ? "<" + href + ">" : href.replace(/[()\\]/g, "\\$&");
        return "[" + body.replace(/[[\]]/g, "\\$&") + "](" + destination + ")";
      }
      case "CODE": return el.parentElement?.tagName === "PRE" ? body : code(body);
      case "PRE": {
        const language = el.previousElementSibling?.firstElementChild?.textContent ?? "";
        const ticks = delimiter(body,3);
        return ticks + language + "\n" + body + (body.endsWith("\n") ? "" : "\n") + ticks + "\n\n";
      }
      case "BLOCKQUOTE": return body.trim().replace(/^/gm,"> ") + "\n\n";
      case "UL": case "OL": return body.trimEnd() + "\n\n";
      case "LI": {
        const list = el.parentElement!;
        const marker = list.tagName === "OL"
          ? ((list as HTMLOListElement).start + Array.prototype.indexOf.call(list.children,el)) + ". " : "- ";
        const box = el.querySelector<HTMLInputElement>(":scope > input[type=checkbox]");
        const task = box ? box.checked ? "[x] " : "[ ] " : "";
        return marker + task + body.trim().replaceAll("\n","\n" + " ".repeat(marker.length)) + "\n";
      }
      case "TD": case "TH": return body.trim().replaceAll("|","\\|") + " | ";
      case "TR": {
        const row = "| " + body.trimEnd() + "\n";
        return el.parentElement?.tagName === "THEAD" ? row + "|" + " --- |".repeat(el.childElementCount) + "\n" : row;
      }
      case "TABLE": return body + "\n";
    }
    // The transcript reserves h1 for the conversation title.
    if (/^H[1-6]$/.test(el.tagName)) return "#".repeat(Math.max(1,Number(el.tagName[1])-1)) + " " + body + "\n\n";
    return body;
  }
}

export const quoteExclusions = "button:not(.rsi-md-file), input, textarea, select, [hidden], [inert], [aria-hidden=true], [data-text-interaction-exclude], .rsi-md-codebar, svg";

function wrap(value:string, marker:string) {
  const text = value.trim();
  return text ? value.replace(text, () => marker + text + marker) : value;
}

function delimiter(value:string, minimum:number) {
  let length = minimum;
  for (const run of value.matchAll(/\x60+/g)) length = Math.max(length, run[0].length + 1);
  return "\x60".repeat(length);
}

function code(text:string) {
  const ticks = delimiter(text,1);
  const pad = /^(?:\x60| .* $)|\x60$/.test(text) ? " " : "";
  return ticks + pad + text + pad + ticks;
}
