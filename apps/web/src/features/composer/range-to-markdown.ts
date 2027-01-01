import type { FenceBlock } from "../../primitives/syntax-highlight.ts";

/** Read a selected run on demand. Do not clone the transcript, move the selection or read hidden controls. */
export function rangeToMarkdown(range: Range): string {
  const common = range.commonAncestorContainer;
  const parent = common.nodeType === 1 ? common as Element : common.parentElement!;
  const selector = "[data-text-interaction-source]";
  const source = parent.closest(selector);
  const block = source && (parent.closest("pre, th, td, li, ul, ol, blockquote, h2, h3, h4, h5, h6, table") ?? parent.closest("p"));
  if (!source) {
    // A selection can span several replies. Their controls, toolbars and the gaps are not message text.
    const parts: string[] = [];
    function collect(root: Element) {
      for (const node of selected<Node>(root)) {
        if (node.nodeType !== 1) continue;
        const el = node as Element;
        if (el.matches(selector)) {
          const text = render(el).trim();
          if (text) parts.push(text);
        } else if (!el.matches(quoteExclusions)) collect(el);
      }
    }
    collect(parent);
    return parts.join("\n\n");
  }
  return render(block && source.contains(block) ? block : source).trim();

  // Range offsets in an element refer to the gap before a child. Inside a
  // descendant the end is inclusive of that branch, down to the final text.
  function boundary(el: Element, node: Node, offset: number, end: boolean): Node | null {
    if (node === el) return el.childNodes.item(offset);
    if (!el.contains(node)) return end ? null : el.firstChild;
    while (node.parentNode !== el) node = node.parentNode!;
    return end ? node.nextSibling : node;
  }

  function tableMarkdown(table: HTMLTableElement) {
    // The renderer creates one header row and a rectangular body. A range
    // from the end of one row to the start of another can skip columns.
    const headers = table.tHead!.rows[0]!;
    const included = new Set<number>();
    let head: string[] | undefined;
    const rows: string[][] = [];
    for (const section of selected<Element>(table)) {
      for (const row of selected<Element>(section)) {
        const values: string[] = [];
        let column: number | undefined;
        for (const cell of selected<HTMLTableCellElement>(row)) {
          column ??= cell.cellIndex;
          const text = render(cell).trim();
          if (text || !cell.textContent) {
            included.add(column);
            values[column] = text;
          }
          column++;
        }
        if (!values.length) continue;
        if (row === headers) head = values;
        else rows.push(values);
      }
    }
    if (!included.size) return "";
    const columns = [...included].sort((a, b) => a - b);
    function line(value: (i: number) => string) {
      return "| " + columns.map(i => value(i).replaceAll("|", "\\|")).join(" | ") + " |\n";
    }
    let result = line(i => head ? head[i] ?? "" : render(headers.cells[i]!, true).trim());
    result += line(i => {
      switch (headers.cells[i]!.className) {
        case "rsi-md-align-left": return ":-";
        case "rsi-md-align-center": return ":-:";
        case "rsi-md-align-right": return "-:";
        default: return "-";
      }
    });
    for (const row of rows) result += line(i => row[i] ?? "");
    return result + "\n";
  }

  function* selected<T extends Node>(el: Element) {
    const stop = boundary(el, range.endContainer, range.endOffset, true);
    let child = boundary(el, range.startContainer, range.startOffset, false);
    for (; child && child !== stop; child = child.nextSibling) yield child as T;
  }

  // A phrase covers the block if it reaches both ends of the visible text.
  // Check the edges without copying the entire heading, quote or list item.
  function coversText(el: Element): boolean {
    const walker = el.ownerDocument.createTreeWalker(el, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, node => {
      if (node.nodeType === 3) return NodeFilter.FILTER_ACCEPT;
      return (node as Element).matches(quoteExclusions) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_SKIP;
    });
    function reachesEdge(start: boolean): boolean {
      walker.currentNode = el;
      let node = start ? walker.firstChild() : walker.lastChild();
      for (; node; node = start ? walker.nextSibling() : walker.previousSibling()) {
        const text = node as Text;
        if (!text.length) continue;
        if (range.comparePoint(text, start ? 0 : text.length) === 0) return true;
        if (/\S/.test(text.substringData(start ? 0 : text.length - 1, 1))) return false;
        const offset = start ? text.data.search(/\S/) : text.data.trimEnd().length;
        if (start ? offset >= 0 : offset > 0) return range.comparePoint(text, offset) === 0;
      }
      return true;
    }
    return reachesEdge(true) && reachesEdge(false);
  }

  function render(node: Node, whole = false, ordinal?: number): string {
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
    if (el.tagName === "TABLE") return tableMarkdown(el as HTMLTableElement);
    let body = "";
    let child = whole ? el.firstChild : boundary(el, range.startContainer, range.startOffset, false);
    const stop = whole ? null : boundary(el, range.endContainer, range.endOffset, true);
    let number = el.tagName === "OL" && child ? listNumber(el, child) : undefined;
    for (; child && child !== stop; child = child.nextSibling) {
      const part = render(child, whole, number);
      if (number !== undefined) number++;
      if (part && el.tagName === "LI" && (child.nodeName === "UL" || child.nodeName === "OL")
          && body && !body.endsWith("\n")) body += "\n";
      body += part;
    }
    if (!body) return "";
    if (el === block && (el.tagName === "LI" || el.tagName === "BLOCKQUOTE" || /^H[1-6]$/.test(el.tagName))
        && !body.trim().includes("\n") && !coversText(el)) return body;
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
        const language = (el.parentElement as FenceBlock).codeInfo;
        const ticks = delimiter(body,3);
        return ticks + language + "\n" + body + (body.endsWith("\n") ? "" : "\n") + ticks + "\n\n";
      }
      case "BLOCKQUOTE": return body.trim().split("\n").map(line => line ? "> " + line : ">").join("\n") + "\n\n";
      case "UL": case "OL": return body.trimEnd() + "\n\n";
      case "LI": {
        const list = el.parentElement!;
        const marker = list.tagName === "OL"
          ? (ordinal ?? listNumber(list, el)) + ". " : "- ";
        const box = el.classList.contains("rsi-task-item") && el.querySelector<HTMLInputElement>("input[type=checkbox]");
        const task = box ? box.checked ? "[x] " : "[ ] " : "";
        const end = list.hasAttribute("data-loose") ? "\n\n" : "\n";
        return marker + task + body.trim().replace(/\n(?=.)/g, "\n" + " ".repeat(marker.length)) + end;
      }
    }
    // The transcript reserves h1 for the conversation title.
    if (/^H[1-6]$/.test(el.tagName)) return "#".repeat(Math.max(1,Number(el.tagName[1])-1)) + " " + body + "\n\n";
    return body;
  }
}

export const quoteExclusions = "button:not(.rsi-md-file), input, textarea, select, [hidden], [inert], [aria-hidden=true], [data-text-interaction-exclude], .rsi-md-codebar, svg";

function listNumber(list: Element, item: Node) {
  return (list as HTMLOListElement).start + Array.prototype.indexOf.call(list.children, item);
}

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
