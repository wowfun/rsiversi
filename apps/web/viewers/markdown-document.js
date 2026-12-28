import {languageFromPath} from "../src/primitives/syntax-highlight.ts";

// Keep one lazy parser entry for both Chat and document previews.
const {parseMarkdownFile, decodeHtmlEntities} = await import("../src/plugins/markdown-grammar.ts");

/** Keep aliases, collections and non-string scalar spelling intact. Never expand aliases. */
export async function frontmatterFields(source) {
  const {parseDocument,isScalar,isMap,isNode} = await import("yaml");
  const parsed = parseDocument(source);
  if (parsed.errors.length) return;
  if (parsed.contents === null) return [];
  if (!isMap(parsed.contents)) return;
  function content(node) {
    if (isScalar(node) && typeof node.value === "string") return node.value.trimEnd();
    if (!isNode(node)) return "";
    const [start,end] = node.range;
    const indent = start - source.lastIndexOf("\n",start - 1) - 1;
    return source.slice(start,end).replace(/\n +/g,spaces => "\n" + spaces.slice(1 + indent)).trimEnd();
  }
  return parsed.contents.items.map(({key,value}) => [content(key),content(value)]);
}

export function markdownDocument(source, assets, node, strings, highlights, imageUrl, parsed = parseMarkdownFile(source)) {
  const article = node("article","md-body");
  const {tokens,frontmatter} = parsed;
  if (frontmatter !== undefined) {
    const metadata = node("section","md-frontmatter");
    metadata.setAttribute("aria-label",strings.frontmatter);
    metadata.append(node("pre","",frontmatter));
    article.append(metadata);
    void frontmatterFields(frontmatter).then(fields => {
      if (!fields || !metadata.isConnected) return;
      if (!fields.length) { metadata.remove(); return; }
      const table = node("table");
      for (const [key,value] of fields) {
        const row = node("tr");
        row.append(node("th","",key),node("td","",value));
        table.append(row);
      }
      metadata.replaceChildren(table);
    }, () => {}); // A verbatim fallback is already visible.
  }

  function append(parent, tokens) {
    for (const token of tokens) block(parent,token);
  }

  function block(parent, token) {
    const {type,text,tokens} = token;
    if (type === "space" || type === "def") return;
    if (type === "text") {
      if (tokens) append(parent,tokens);
      else parent.append(decodeHtmlEntities(text));
      return;
    }
    if (type === "escape" || type === "html") { parent.append(text); return; }
    if (type === "code") {
      const pre = node("pre");
      const code = node("code","",text);
      pre.append(code);
      parent.append(pre);
      if (!highlights) return;
      const lang = languageFromPath("x." + (token.lang ?? "").split(/\s/,1)[0]);
      if (lang !== "text") {
        const carry = {};
        let offset = 0;
        for (const line of text.split("\n")) {
          highlights.paint(code.firstChild,line,offset,lang,carry);
          offset += line.length + 1;
        }
      }
      return;
    }
    if (type === "codespan") { parent.append(node("code","",text)); return; }
    if (type === "image") {
      const asset = assets?.get(token.href);
      if (asset?.kind !== "image") { parent.append(text || token.href); return; }
      const image = node("img");
      image.alt = text;
      image.loading = "lazy";
      image.decoding = "async";
      image.src = imageUrl(asset);
      parent.append(image);
      return;
    }
    if (type === "link") {
      if (!/^(?:https?:\/\/|mailto:)/i.test(token.href)) { append(parent,tokens); return; }
      const link = node("a");
      link.href = token.href;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      append(link,tokens);
      parent.append(link);
      return;
    }
    if (type === "checkbox") {
      const box = node("input");
      box.type = "checkbox";
      box.disabled = true;
      box.checked = token.checked;
      parent.append(box);
      return;
    }
    if (type === "table") {
      const grid = node("table");
      function row(section, cells) {
        const tr = section.insertRow();
        for (const cell of cells) {
          const td = node(cell.header ? "th" : "td");
          if (cell.align) td.style.textAlign = cell.align;
          append(td,cell.tokens);
          tr.append(td);
        }
      }
      row(grid.createTHead(),token.header);
      const body = grid.createTBody();
      for (const cells of token.rows) row(body,cells);
      parent.append(grid);
      return;
    }
    const tag = type === "heading" ? "h"+token.depth : type === "list" ? token.ordered ? "ol" : "ul"
      : type === "list_item" ? "li" : type === "paragraph" ? "p" : type;
    const element = node(tag);
    if (tag === "ol") element.start = token.start;
    if (tokens || token.items) append(element,tokens ?? token.items);
    parent.append(element);
  }

  let offset = 0;
  function more() {
    const chunk = node("div","md-chunk");
    let count = 0;
    while (offset < tokens.length && count < 32) {
      const token = tokens[offset++];
      if (token.type === "space") continue;
      block(chunk,token);
      count++;
    }
    article.append(chunk);
    return offset < tokens.length;
  }
  return {article,more};
}
