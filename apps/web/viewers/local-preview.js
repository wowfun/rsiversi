import DOMPurify from "dompurify";
import {mountSource} from "./source-view.js";

const labels = {
  en: {
    sheet: "Worksheet",
    loading: "Opening document…",
    encoding: "Save the file as UTF-8 or BOM-marked UTF-16 and try again.",
    large: "The document exceeds the preview size limit.",
    invalid: "The file could not be read in this preview format.",
    timeout: "The document took too long to open.",
    empty: "This worksheet has no visible cells.",
    formulaWarn: "Formula results may be missing or out of date.",
    fit: "Fit",
    actualSize: "Actual size",
    zoomIn: "Zoom in",
    zoomOut: "Zoom out",
    rotateLeft: "Rotate left",
    rotateRight: "Rotate right",
    prevPage: "Previous page",
    nextPage: "Next page",
    rendered: "Rendered",
    source: "Source",
    staticSafe: "Static safe",
    preview: "Preview",
    wrap: "Wrap lines",
    find:"Find in file", previous:"Previous match", next:"Next match", close:"Close search", noMatches:"No matches",
    unified: "Unified",
    split: "Split",
    frontmatter: "Frontmatter",
  },
  "zh-CN": {
    sheet: "工作表",
    loading: "正在打开文档…",
    encoding: "请将文件另存为 UTF-8 或带 BOM 的 UTF-16 后重试。",
    large: "文档超过预览大小限制。",
    invalid: "无法将此文件按此预览格式读取。",
    timeout: "打开文档超时。",
    empty: "此工作表没有可见单元格。",
    formulaWarn: "公式结果可能缺失或已过期。",
    fit: "适应宽度",
    actualSize: "原始尺寸",
    zoomIn: "放大",
    zoomOut: "缩小",
    rotateLeft: "向左旋转",
    rotateRight: "向右旋转",
    prevPage: "上一页",
    nextPage: "下一页",
    rendered: "渲染视图",
    source: "源码",
    staticSafe: "安全静态",
    preview: "预览",
    wrap: "自动换行",
    find:"在文件中查找", previous:"上一个匹配项", next:"下一个匹配项", close:"关闭查找", noMatches:"无匹配项",
    unified: "统一视图",
    split: "并排视图",
    frontmatter: "前置元数据",
  },
};

const PREVIEW_HIGHLIGHT_KEYS = [
  "source-match",
  "rsi-tok-kw",
  "rsi-tok-str",
  "rsi-tok-cmt",
  "rsi-tok-num",
  "rsi-tok-typ",
  "rsi-tok-tag",
];

/* ---------- Single-Pass Syntax Highlighting via CSS Custom Highlight API ---------- */
const KW_SET = new Set([
  "as", "async", "await", "break", "case", "catch", "class", "const", "continue", "crate",
  "default", "def", "del", "do", "dyn", "elif", "else", "enum", "export", "extends", "extern",
  "false", "finally", "fn", "for", "from", "func", "function", "go", "if", "impl", "import",
  "in", "instanceof", "interface", "is", "lambda", "let", "loop", "match", "mod", "move",
  "mut", "namespace", "new", "nil", "None", "not", "null", "or", "package", "pass", "private",
  "protected", "pub", "public", "raise", "readonly", "ref", "return", "self", "Self", "static",
  "struct", "super", "switch", "this", "throw", "trait", "true", "True", "False", "try",
  "type", "typeof", "undefined", "unsafe", "use", "var", "void", "where", "while", "with", "yield",
]);

function langFromName(name) {
  const ext = /\.([a-z0-9]+)$/i.exec(name || "")?.[1]?.toLowerCase() || "";
  if (["ts", "tsx", "mts", "js", "jsx", "mjs", "cjs"].includes(ext)) return "ts";
  if (ext === "rs") return "rust";
  if (ext === "py") return "python";
  if (["go", "c", "h", "cpp", "hpp", "java", "kt", "cs"].includes(ext)) return "c";
  if (["json", "jsonc"].includes(ext)) return "json";
  if (["toml", "yaml", "yml", "sh", "bash"].includes(ext)) return "hash";
  if (["html", "htm", "xml", "svg"].includes(ext)) return "html";
  if (["css", "scss"].includes(ext)) return "css";
  if (["md", "markdown"].includes(ext)) return "md";
  return "text";
}

const CHAR_FLAGS = new Uint8Array(128);
for (let c = 48; c <= 57; c++) CHAR_FLAGS[c] |= 1 | 2 | 4;
for (let c = 65; c <= 90; c++) CHAR_FLAGS[c] |= 1 | 4 | (c <= 70 ? 2 : 0);
for (let c = 97; c <= 122; c++) CHAR_FLAGS[c] |= 1 | 4 | 8 | (c <= 102 ? 2 : 0);
CHAR_FLAGS[95] |= 1 | 2 | 4; // '_'
CHAR_FLAGS[45] |= 1; // '-'
CHAR_FLAGS[46] |= 2; // '.'
CHAR_FLAGS[120] |= 2; // 'x'
CHAR_FLAGS[88] |= 2; // 'X'
CHAR_FLAGS[36] |= 4; // '$'

function tokenizeLine(line, lang) {
  if (!line || lang === "text") return [];
  const toks = [];
  const len = line.length;
  const hashCmt = lang === "python" || lang === "hash";
  const slashCmt = !hashCmt && lang !== "html" && lang !== "md";
  let i = 0;
  while (i < len) {
    const ch = line.charCodeAt(i);
    if (slashCmt && ch === 47 && line.charCodeAt(i + 1) === 47) {
      toks.push(["cmt", i, len]);
      break;
    }
    if (slashCmt && ch === 47 && line.charCodeAt(i + 1) === 42) {
      const end = line.indexOf("*/", i + 2);
      const stop = end >= 0 ? end + 2 : len;
      toks.push(["cmt", i, stop]);
      i = stop;
      continue;
    }
    if (hashCmt && ch === 35) {
      toks.push(["cmt", i, len]);
      break;
    }
    if (lang === "html" && ch === 60) {
      let j = i + 1;
      if (line.charCodeAt(j) === 47) j++;
      const c0 = line.charCodeAt(j);
      if ((c0 >= 65 && c0 <= 90) || (c0 >= 97 && c0 <= 122)) {
        while (j < len) {
          const cj = line.charCodeAt(j);
          if (cj >= 128 || (CHAR_FLAGS[cj] & 1) === 0) break;
          j++;
        }
        toks.push(["tag", i, j]);
        i = j;
        continue;
      }
    }
    if (ch === 34 || ch === 39 || ch === 96) {
      let j = i + 1;
      while (j < len) {
        const c = line.charCodeAt(j);
        if (c === 92) { j += 2; continue; }
        if (c === ch) { j++; break; }
        j++;
      }
      toks.push(["str", i, Math.min(j, len)]);
      i = j;
      continue;
    }
    if (ch >= 48 && ch <= 57) {
      let j = i + 1;
      while (j < len) {
        const cj = line.charCodeAt(j);
        if (cj >= 128 || (CHAR_FLAGS[cj] & 2) === 0) break;
        j++;
      }
      toks.push(["num", i, j]);
      i = j;
      continue;
    }
    if ((ch >= 65 && ch <= 90) || (ch >= 97 && ch <= 122) || ch === 95 || ch === 36) {
      let j = i + 1;
      let hasLower = false;
      while (j < len) {
        const cj = line.charCodeAt(j);
        if (cj >= 128 || (CHAR_FLAGS[cj] & 4) === 0) break;
        if ((CHAR_FLAGS[cj] & 8) !== 0) hasLower = true;
        j++;
      }
      const word = line.slice(i, j);
      if (lang === "json") {
        if (word === "true" || word === "false" || word === "null") toks.push(["kw", i, j]);
      } else if (KW_SET.has(word)) {
        toks.push(["kw", i, j]);
      } else if (ch >= 65 && ch <= 90 && j - i > 1 && hasLower) {
        toks.push(["typ", i, j]);
      }
      i = j;
      continue;
    }
    i++;
  }
  return toks;
}

let cachedPdfParser;
let cachedOpenXmlDoc;
let cachedOpenXmlSheet;
let cachedDelimitedSheet;
let cachedWorkbookLayout;

export function createLocalPreviewRenderer(hostElement) {
  const doc = hostElement.ownerDocument;
  const win = doc.defaultView || window;
  const isDocumentBody = hostElement === doc.body;
  let sourceView, revealLine;
  let docAbort = new AbortController();
  let docAbortUsed = false;
  let hasTokenHighlights = false;
  let activeCleanups = [];
  let pooledPdfCanvas = null;
  let pooledImageView = null;
  const frameByteCache = new Map();
  const activeBlobUrls = new Set();

  function clearTokenHighlights() {
    if (!hasTokenHighlights) return;
    hasTokenHighlights = false;
    const highlights = win.CSS?.highlights;
    if (!highlights) return;
    for (const key of PREVIEW_HIGHLIGHT_KEYS) highlights.delete(key);
  }

  function createManagedBlobUrl(bytes, mime) {
    const url = URL.createObjectURL(new Blob([bytes], { type: mime || "application/octet-stream" }));
    activeBlobUrls.add(url);
    return url;
  }

  function revokeManagedBlobUrls() {
    for (const url of activeBlobUrls) URL.revokeObjectURL(url);
    activeBlobUrls.clear();
  }
  win.addEventListener("pagehide", revokeManagedBlobUrls);

  function node(tag, className, text) {
    const element = doc.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = text;
    return element;
  }

  function makeButton(label, onClick, pressed) {
    const btn = node("button", "", label);
    btn.type = "button";
    if (pressed !== undefined) btn.setAttribute("aria-pressed", String(pressed));
    btn.addEventListener("click", onClick);
    return btn;
  }

  function iconButton(glyph, name, onClick) {
    const button = makeButton(glyph, onClick);
    button.title = name;
    button.setAttribute("aria-label", name);
    return button;
  }

  function setSheetHostClass(isSheet) {
    if (isDocumentBody) hostElement.className = isSheet ? "sheet" : "";
    else hostElement.classList.toggle("sheet", isSheet);
  }

  let renderGeneration = 0;

  function resetPreviewState() {
    renderGeneration++;
    if (sourceView) {
      sourceView.dispose();
      sourceView = undefined;
    }
    revealLine = undefined;
    if (docAbortUsed) {
      docAbort.abort();
      docAbort = new AbortController();
      docAbortUsed = false;
    }
    if (activeCleanups.length) {
      const cleanups = activeCleanups;
      activeCleanups = [];
      for (const fn of cleanups) {
        try { fn(); } catch {}
      }
    }
    if (activeBlobUrls.size) {
      if (pooledImageView) pooledImageView.img.removeAttribute("src");
      revokeManagedBlobUrls();
    }
    if (hasTokenHighlights) clearTokenHighlights();
    setSheetHostClass(false);
    if (hostElement.firstChild) hostElement.replaceChildren();
  }

  function mountErrorNotice(error, strings) {
    const reason = ["large", "encoding"].includes(error?.message) ? error.message : "invalid";
    const notice = node("p", "notice", strings[reason] ?? strings.invalid);
    notice.setAttribute("role", "status");
    hostElement.replaceChildren(notice);
  }

  function applyTokenHighlights(targets, lang, append = false, start = 0, end = targets.length) {
    const highlights = win.CSS?.highlights;
    if (!highlights || typeof win.Highlight !== "function" || typeof win.StaticRange !== "function") {
      return 0;
    }
    const buckets = {};
    if (!append) clearTokenHighlights();
    let total = 0;
    for (let i = start; i < end; i++) {
      const {node,text,offset} = targets[i];
      for (const [kind,s,e] of tokenizeLine(text,lang)) {
        let bucket = buckets[kind];
        if (!bucket) {
          const key = "rsi-tok-" + kind;
          bucket = highlights.get(key);
          if (!bucket) {
            hasTokenHighlights = true;
            highlights.set(key, bucket = new win.Highlight());
          }
          buckets[kind] = bucket;
        }
        bucket.add(new win.StaticRange({startContainer:node,startOffset:offset+s,endContainer:node,endOffset:offset+e}));
        total++;
      }
    }
    return total;
  }

/* ---------- Code & Diff Preview ---------- */
function mountCode(text, name, strings) {
  const lang = langFromName(name);
  const shell = node("div", "preview-shell");
  const stage = node("div", lang === "text" ? "preview-stage code-wrap is-plain-text" : "preview-stage code-wrap");
  sourceView = mountSource(stage,text,lang,strings,applyTokenHighlights);
  revealLine = sourceView.scrollToLine;
  if (lang === "text") {
    shell.append(stage);
    hostElement.replaceChildren(shell);
    return;
  }
  const bar = node("div", "preview-bar");
  let wrapped = false;
  const wrapBtn = makeButton(strings.wrap, () => {
    wrapped = !wrapped;
    wrapBtn.setAttribute("aria-pressed", String(wrapped));
    sourceView.pre.classList.toggle("is-wrapped", wrapped);
  }, wrapped);

  bar.append(node("span", "meta-pill", lang.toUpperCase()), node("span", "spacer"), wrapBtn);
  shell.append(bar, stage);
  hostElement.replaceChildren(shell);
}

function mountDiff(text, name, strings) {
  const shell = node("div", "preview-shell");
  const bar = node("div", "preview-bar");
  const stage = node("div", "preview-stage");
  let mode = "unified";
  const rawLines = text.split(/\r?\n/);

  const parsed = [];
  let oldLn = 1, newLn = 1;
  for (const raw of rawLines) {
    const hm = /^@@\s+-(\d+)(?:,\d+)?\s+\+(\d+)(?:,\d+)?\s+@@/.exec(raw);
    if (hm) {
      oldLn = Number(hm[1]);
      newLn = Number(hm[2]);
      parsed.push({ kind: "hdr", text: raw, oldLn: null, newLn: null });
    } else if (raw.startsWith("+++") || raw.startsWith("---") || raw.startsWith("diff ")) {
      parsed.push({ kind: "hdr", text: raw, oldLn: null, newLn: null });
    } else if (raw.startsWith("+")) {
      parsed.push({ kind: "add", text: raw, oldLn: null, newLn: newLn++ });
    } else if (raw.startsWith("-")) {
      parsed.push({ kind: "del", text: raw, oldLn: oldLn++, newLn: null });
    } else {
      parsed.push({ kind: "ctx", text: raw, oldLn: oldLn++, newLn: newLn++ });
    }
  }

  function render() {
    const frag = doc.createDocumentFragment();
    const hlTargets = [];
    const pre = node("pre", "diff-pre");
    pre.dataset.diffMode = mode;
    if (mode === "unified") {
      for (const row of parsed) {
        if (row.kind === "hdr") {
          frag.append(node("div", "diff-hdr", row.text));
          continue;
        }
        const el = node("div", `diff-line diff-${row.kind}`);
        const ln = row.newLn ?? row.oldLn;
        if (ln !== null) el.dataset.ln = String(ln);
        const tn = doc.createTextNode(row.text);
        el.append(tn);
        hlTargets.push({ node: tn, text: row.text.slice(1), offset: 1 });
        frag.append(el);
      }
    } else {
      for (let i = 0; i < parsed.length; ) {
        const cur = parsed[i];
        if (cur.kind === "hdr") {
          frag.append(node("div", "diff-hdr", cur.text));
          i++;
          continue;
        }
        if (cur.kind === "del") {
          const dels = [];
          while (i < parsed.length && parsed[i].kind === "del") dels.push(parsed[i++]);
          const adds = [];
          while (i < parsed.length && parsed[i].kind === "add") adds.push(parsed[i++]);
          const n = Math.max(dels.length, adds.length);
          for (let k = 0; k < n; k++) {
            const pair = node("div", "diff-split-row");
            const l = dels[k], r = adds[k];
            const lc = node("div", l ? "diff-split-cell diff-line diff-del" : "diff-split-cell diff-split-empty");
            if (l) {
              lc.dataset.ln = String(l.oldLn);
              const tn = doc.createTextNode(l.text);
              lc.append(tn);
              hlTargets.push({ node: tn, text: l.text.slice(1), offset: 1 });
            }
            const rc = node("div", r ? "diff-split-cell diff-line diff-add" : "diff-split-cell diff-split-empty");
            if (r) {
              rc.dataset.ln = String(r.newLn);
              const tn = doc.createTextNode(r.text);
              rc.append(tn);
              hlTargets.push({ node: tn, text: r.text.slice(1), offset: 1 });
            }
            pair.append(lc, rc);
            frag.append(pair);
          }
        } else if (cur.kind === "add") {
          const pair = node("div", "diff-split-row");
          const lc = node("div", "diff-split-cell diff-split-empty");
          const rc = node("div", "diff-split-cell diff-line diff-add");
          rc.dataset.ln = String(cur.newLn);
          const tn = doc.createTextNode(cur.text);
          rc.append(tn);
          hlTargets.push({ node: tn, text: cur.text.slice(1), offset: 1 });
          pair.append(lc, rc);
          frag.append(pair);
          i++;
        } else {
          const pair = node("div", "diff-split-row");
          for (const side of ["l", "r"]) {
            const cell = node("div", "diff-split-cell diff-line");
            cell.dataset.ln = String(side === "l" ? cur.oldLn : cur.newLn);
            const tn = doc.createTextNode(cur.text);
            cell.append(tn);
            hlTargets.push({ node: tn, text: cur.text.slice(1), offset: 1 });
            pair.append(cell);
          }
          frag.append(pair);
          i++;
        }
      }
    }
    pre.append(frag);
    stage.replaceChildren(pre);
    applyTokenHighlights(hlTargets, "ts", false, 0, Math.min(4000,hlTargets.length));
  }

  const uBtn = makeButton(strings.unified, () => {
    mode = "unified";
    uBtn.setAttribute("aria-pressed", "true");
    sBtn.setAttribute("aria-pressed", "false");
    render();
  }, true);
  const sBtn = makeButton(strings.split, () => {
    mode = "split";
    uBtn.setAttribute("aria-pressed", "false");
    sBtn.setAttribute("aria-pressed", "true");
    render();
  }, false);
  bar.append(uBtn, sBtn);
  shell.append(bar, stage);
  hostElement.replaceChildren(shell);
  render();
}

/* ---------- Markdown + YAML Frontmatter ---------- */
function parseFrontmatter(source) {
  const m = /^---\r?\n([\s\S]*?)\r?\n(?:---|\.\.\.)(?:\r?\n|$)/.exec(source);
  if (!m) return { fields: [], body: source };
  const fields = [];
  for (const line of m[1].split(/\r?\n/)) {
    const kv = /^\s*([A-Za-z0-9_.-]+)\s*:\s*(.*)$/.exec(line);
    if (kv) fields.push([kv[1], kv[2].replace(/^['"]|['"]$/g, "")]);
  }
  return { fields, body: source.slice(m[0].length) };
}

const INLINE_MD_RE = /(\*\*[^*]+\*\*|`[^`]+`|\*[^*]+\*|(?<!\\)!?\[([^\[\]]*)\]\(([^()]+)\))/g;

function appendInline(parent, text, assets) {
  if (!text) return;
  if (text.indexOf("*") < 0 && text.indexOf("`") < 0 && text.indexOf("[") < 0) {
    parent.textContent = text;
    return;
  }
  INLINE_MD_RE.lastIndex = 0;
  let last = 0, m;
  while ((m = INLINE_MD_RE.exec(text)) !== null) {
    if (m.index > last) parent.append(doc.createTextNode(text.slice(last, m.index)));
    const tok = m[0];
    if (tok.startsWith("**")) parent.append(node("strong", "", tok.slice(2, -2)));
    else if (tok.startsWith("`")) parent.append(node("code", "", tok.slice(1, -1)));
    else if (tok.startsWith("*")) parent.append(node("em", "", tok.slice(1, -1)));
    else if (tok.startsWith("!")) {
      const asset = assets?.get(m[3].trim());
      if (asset) {
        const image = node("img");
        image.alt = m[2];
        image.loading = "lazy";
        image.decoding = "async";
        if (!asset.url) {
          asset.url = URL.createObjectURL(asset.data);
          activeBlobUrls.add(asset.url);
        }
        image.src = asset.url;
        parent.append(image);
      } else parent.append(m[2] || m[3]);
    } else if (m[3]) {
      const href = m[3].trim();
      if (/^https?:\/\//i.test(href) || /^mailto:/i.test(href)) {
        const a = node("a", "", m[2]);
        a.href = href;
        a.target = "_blank";
        a.rel = "noopener noreferrer";
        parent.append(a);
      } else {
        parent.append(doc.createTextNode(m[2]));
      }
    }
    last = m.index + tok.length;
  }
  if (last < text.length) parent.append(doc.createTextNode(text.slice(last)));
}

function renderMarkdownDom(source, strings, assets) {
  const appendInlineMarkdown = (parent,text) => appendInline(parent,text,assets);
  const { fields, body } = parseFrontmatter(source);
  const article = node("article", "md-body");
  let blockCount = 0;
  let chunkEl = null;
  const eagerBlocks = 16;
  const chunkSize = 24;
  if (fields.length > 0) {
    const fm = node("section", "md-frontmatter");
    fm.setAttribute("aria-label", strings.frontmatter);
    const tbl = node("table");
    for (const [k, v] of fields) {
      const tr = node("tr");
      tr.append(node("th", "", k), node("td", "", v));
      tbl.append(tr);
    }
    fm.append(tbl);
    article.append(fm);
  }
  const hlTargets = [];
  const bodyLen = body.length;
  let cursor = 0;
  let peeked = null;
  function sliceLineAt(start) {
    if (start >= bodyLen) return null;
    const nl = body.indexOf("\n", start);
    if (nl < 0) {
      const line = body.charCodeAt(bodyLen - 1) === 13 ? body.slice(start, bodyLen - 1) : body.slice(start);
      return { line, next: bodyLen };
    }
    const end = nl > start && body.charCodeAt(nl - 1) === 13 ? nl - 1 : nl;
    return { line: body.slice(start, end), next: nl + 1 };
  }
  function readLine() {
    if (peeked !== null) {
      const line = peeked;
      peeked = null;
      return line;
    }
    const hit = sliceLineAt(cursor);
    if (!hit) return null;
    cursor = hit.next;
    return hit.line;
  }
  function peekLine() {
    if (peeked === null && cursor < bodyLen) peeked = readLine();
    return peeked;
  }
  function peekSecondLine() {
    peekLine();
    const hit = sliceLineAt(cursor);
    return hit ? hit.line : null;
  }
  function parseBlocks(targetParent, maxBlocks) {
    const limit = blockCount + maxBlocks;
    const appendBlock = el => {
      if (blockCount < eagerBlocks) {
        targetParent.append(el);
      } else {
        if (!chunkEl || (blockCount - eagerBlocks) % chunkSize === 0) {
          chunkEl = node("div", "md-chunk");
          targetParent.append(chunkEl);
        }
        chunkEl.append(el);
      }
      blockCount++;
    };
    while (blockCount < limit) {
      const line = peekLine();
      if (line === null) break;
      if (!line.trim()) { readLine(); continue; }
      const fence = /^```([a-z0-9_-]*)/i.exec(line);
      if (fence) {
        readLine();
        const codeLang = fence[1] ? langFromName("x." + fence[1]) : "text";
        const codeLines = [];
        while (true) {
          const next = peekLine();
          if (next === null) break;
          readLine();
          if (/^```/.test(next)) break;
          codeLines.push(next);
        }
        const pre = node("pre");
        const code = node("code");
        const text = codeLines.join("\n");
        const tn = doc.createTextNode(text);
        code.append(tn);
        if (codeLang !== "text") hlTargets.push({ node: tn, text, offset: 0 });
        pre.append(code);
        appendBlock(pre);
        continue;
      }
      const hm = /^(#{1,6})\s+(.*)$/.exec(line);
      if (hm) {
        readLine();
        const h = node(`h${hm[1].length}`);
        appendInlineMarkdown(h, hm[2]);
        appendBlock(h);
        continue;
      }
      if (line.includes("|")) {
        const sep = peekSecondLine();
        if (sep !== null && /^\s*\|?[\s:-]+\|[\s|:-]*$/.test(sep)) {
          readLine();
          readLine();
          const splitRow = r => r.replace(/^\s*\||\|\s*$/g, "").split("|").map(s => s.trim());
          const headers = splitRow(line);
          const tbl = node("table");
          const thead = node("thead");
          const htr = node("tr");
          for (const h of headers) { const th = node("th"); appendInlineMarkdown(th, h); htr.append(th); }
          thead.append(htr);
          tbl.append(thead);
          const tbody = node("tbody");
          while (true) {
            const rowLine = peekLine();
            if (rowLine === null || !rowLine.includes("|") || !rowLine.trim()) break;
            readLine();
            const tr = node("tr");
            for (const cell of splitRow(rowLine)) { const td = node("td"); appendInlineMarkdown(td, cell); tr.append(td); }
            tbody.append(tr);
          }
          tbl.append(tbody);
          appendBlock(tbl);
          continue;
        }
      }
      if (/^\s*>\s?/.test(line)) {
        const bq = node("blockquote");
        const qLines = [];
        while (true) {
          const ql = peekLine();
          if (ql === null || !/^\s*>\s?/.test(ql)) break;
          readLine();
          qLines.push(ql.replace(/^\s*>\s?/, ""));
        }
        appendInlineMarkdown(bq, qLines.join(" "));
        appendBlock(bq);
        continue;
      }
      if (/^\s*[-*+]\s+/.test(line)) {
        const ul = node("ul");
        while (true) {
          const il = peekLine();
          if (il === null || !/^\s*[-*+]\s+/.test(il)) break;
          readLine();
          const li = node("li");
          appendInlineMarkdown(li, il.replace(/^\s*[-*+]\s+/, ""));
          ul.append(li);
        }
        appendBlock(ul);
        continue;
      }
      const pLines = [];
      while (true) {
        const pl = peekLine();
        if (pl === null || !pl.trim() || /^(#{1,6}\s|```|\s*>\s?|\s*[-*+]\s+)/.test(pl)) break;
        readLine();
        pLines.push(pl);
      }
      const p = node("p");
      appendInlineMarkdown(p, pLines.join(" "));
      appendBlock(p);
    }
  }
  parseBlocks(article, eagerBlocks);
  const appendNextBatch = peekLine() !== null
    ? (batchBlocks = chunkSize * 2) => {
        if (peekLine() === null) return false;
        const frag = doc.createDocumentFragment();
        chunkEl = null;
        parseBlocks(frag, batchBlocks);
        article.append(frag);
        return peekLine() !== null;
      }
    : null;
  return { article, hlTargets, appendNextBatch };
}

function mountMarkdown(text, strings, assets) {
  const shell = node("div", "preview-shell");
  const bar = node("div", "preview-bar");
  const stage = node("div", "preview-stage");
  let view = "rendered";
  let mdObserver = null;
  const disconnectMdObserver = () => {
    if (mdObserver) { mdObserver.disconnect(); mdObserver = null; }
  };
  activeCleanups.push(disconnectMdObserver);

  function render() {
    disconnectMdObserver();
    sourceView?.dispose();
    sourceView = undefined;
    if (view === "source") {
      clearTokenHighlights();
      sourceView = mountSource(stage,text,"text",strings,applyTokenHighlights,true);
    } else {
      const { article, hlTargets, appendNextBatch } = renderMarkdownDom(text, strings, assets);
      let highlighted = Math.min(4, hlTargets.length);
      applyTokenHighlights(hlTargets, "ts", false, 0, highlighted);
      if (appendNextBatch) {
        if (typeof win.IntersectionObserver === "function") {
          const sentinel = node("div", "md-tail-sentinel");
          article.append(sentinel);
          mdObserver = new win.IntersectionObserver(entries => {
            if (!entries.some(e => e.isIntersecting)) return;
            sentinel.remove();
            const hasMore = appendNextBatch(48);
            if (hlTargets.length > highlighted) {
              applyTokenHighlights(hlTargets, "ts", true, highlighted, hlTargets.length);
              highlighted = hlTargets.length;
            }
            if (hasMore) {
              article.append(sentinel);
            } else {
              disconnectMdObserver();
            }
          }, { root: stage, rootMargin: "400px" });
          mdObserver.observe(sentinel);
        } else {
          appendNextBatch(Infinity);
          if (hlTargets.length > highlighted) {
            applyTokenHighlights(hlTargets, "ts", true, highlighted, hlTargets.length);
          }
        }
      } else if (hlTargets.length > highlighted) {
        applyTokenHighlights(hlTargets, "ts", true, highlighted, hlTargets.length);
      }
      stage.replaceChildren(article);
    }
  }
  const rBtn = makeButton(strings.rendered, () => {
    view = "rendered";
    rBtn.setAttribute("aria-pressed", "true");
    sBtn.setAttribute("aria-pressed", "false");
    render();
  }, true);
  const sBtn = makeButton(strings.source, () => {
    view = "source";
    rBtn.setAttribute("aria-pressed", "false");
    sBtn.setAttribute("aria-pressed", "true");
    render();
  }, false);
  revealLine = line => {
    if (view !== "source") sBtn.click();
    sourceView.scrollToLine(line);
  };
  bar.append(rBtn, sBtn);
  shell.append(bar, stage);
  hostElement.replaceChildren(shell);
  render();
}

/* ---------- Sandboxed HTML Preview ---------- */
function packedHtml(DOMPurify, text, assets, preview) {
  const fragment = DOMPurify.sanitize(text, {
    RETURN_DOM_FRAGMENT:true,
    FORCE_BODY:true,
    FORBID_TAGS:["noscript","base","meta","iframe","frame","object","embed",
      "set","animate","animateMotion","animateTransform","template"],
    FORBID_ATTR:preview ? ["xlink:href"] : ["href","xlink:href"],
    ADD_TAGS:preview && assets ? ["link"] : [],
  });
  if (preview) {
    for (const link of fragment.querySelectorAll("link")) {
      const asset = assets?.get(link.getAttribute("href"));
      if (asset?.kind === "stylesheet" && link.rel.toLowerCase().split(/\s+/).includes("stylesheet")) {
        const sheet = node("style","",asset.data);
        if (link.media) sheet.media = link.media;
        link.replaceWith(sheet);
      } else link.remove();
    }
    for (const anchor of fragment.querySelectorAll('[href]:not([href^="#"])')) anchor.removeAttribute("href");
  }
  return fragment;
}

function mountHtml(DOMPurify, text, strings, name, assets) {
  const shell = node("div","preview-shell");
  const bar = node("div","preview-bar");
  const stage = node("div","preview-stage");
  let mode = "static";
  let file;
  if (assets?.size) {
    file = node("select","linked-source");
    file.setAttribute("aria-label",strings.source);
    file.add(new Option(name,""));
    for (const key of assets.keys()) file.add(new Option(key,key));
    file.addEventListener("change",render);
    shell.append(file);
  }

  function render() {
    sourceView?.dispose();
    sourceView = undefined;
    if (file) file.hidden = mode !== "source";
    if (mode === "source") {
      const source = assets?.get(file?.value);
      sourceView = mountSource(stage,source?.data ?? text,source?.kind === "script" ? "js" : "text",
        strings,applyTokenHighlights,true);
      return;
    }
    const host = node("div","html-sandbox-host");
    host.attachShadow({mode:"open"}).append(packedHtml(DOMPurify,text,assets,mode === "preview"));
    stage.replaceChildren(host);
  }

  for (const [value, label] of [["static", strings.staticSafe], ["preview", strings.preview], ["source", strings.source]]) {
    const button = makeButton(label, () => {
      if (value === mode) return;
      mode = value;
      bar.querySelector('[aria-pressed="true"]').setAttribute("aria-pressed", "false");
      button.setAttribute("aria-pressed", "true");
      render();
    }, mode === value);
    if (value === "source") revealLine = line => {
      if (file?.value) {
        file.value = "";
        if (mode === "source") render();
      }
      if (mode !== "source") button.click();
      sourceView.scrollToLine(line);
    };
    bar.append(button);
  }
  shell.prepend(bar);
  shell.append(stage);
  hostElement.replaceChildren(shell);
  render();
}

/* ---------- Image / SVG Preview with ZoomControls (25%-400%) & Grab/Grabbing Pan ---------- */
function mountImage(bytes, mime, name, strings) {
  if (!pooledImageView) {
    const shell = node("div", "preview-shell");
    const bar = node("div", "preview-bar");
    const stage = node("div", "img-stage");
    const img = node("img", "preview-image");
    img.draggable = false;
    img.decoding = "sync";
    stage.append(img);
    const view = {
      shell, bar, stage, img,
      fit: null, out: null, percent: null, into: null, actual: null,
      zoom: null, drag: undefined, strings,
      lastStageW: -1, lastStageH: -1,
    };
    const scale = measuredWidth =>
      view.zoom ?? (measuredWidth ?? img.offsetWidth) / (img.naturalWidth || 1);
    const refresh = () => {
      if (!img.naturalWidth) return;
      const sw = stage.clientWidth;
      const sh = stage.clientHeight;
      view.lastStageW = sw;
      view.lastStageH = sh;
      const measuredWidth = view.zoom === null ? img.offsetWidth : 0;
      const pannable = stage.scrollWidth > sw || stage.scrollHeight > sh;
      const current = scale(measuredWidth);
      const label = Math.round(current * 100) + "%";
      if (view.percent.textContent !== label) view.percent.textContent = label;
      view.out.disabled = current <= 0.25;
      view.into.disabled = current >= 4;
      stage.classList.toggle("is-pannable", pannable);
      stage.tabIndex = pannable ? 0 : -1;
    };
    const setZoom = (next, event) => {
      if (next !== null) next = Math.max(0.25, Math.min(4, next));
      if (next === view.zoom) return;
      const previous = img.getBoundingClientRect();
      const x = event?.clientX ?? stage.offsetLeft + stage.clientWidth / 2;
      const y = event?.clientY ?? stage.offsetTop + stage.clientHeight / 2;
      view.zoom = next;
      view.fit.setAttribute("aria-pressed", String(view.zoom === null));
      view.actual.setAttribute("aria-pressed", String(view.zoom === 1));
      img.style.maxWidth = view.zoom === null ? "100%" : "none";
      img.style.width = view.zoom === null ? "" : img.naturalWidth * view.zoom + "px";
      const bounds = img.getBoundingClientRect();
      const ratio = bounds.width / (previous.width || 1);
      stage.scrollLeft += bounds.left + (x - previous.left) * ratio - x;
      stage.scrollTop += bounds.top + (y - previous.top) * ratio - y;
      refresh();
    };
    view.fit = makeButton(strings.fit, () => setZoom(null), true);
    view.out = iconButton("−", strings.zoomOut, () => setZoom(scale() - 0.25));
    view.percent = node("output", "meta-pill");
    view.into = iconButton("+", strings.zoomIn, () => setZoom(scale() + 0.25));
    view.actual = makeButton(strings.actualSize, () => setZoom(1), false);
    bar.append(view.fit, view.out, view.percent, view.into, view.actual);
    shell.append(bar, stage);
    stage.addEventListener("wheel", event => {
      if (!(event.ctrlKey || event.metaKey) || !event.deltaY || !img.naturalWidth) return;
      event.preventDefault();
      const unit = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16
        : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? stage.clientHeight : 1;
      const delta = Math.max(-40, Math.min(40, event.deltaY * unit));
      if (delta > 0 ? view.out.disabled : view.into.disabled) return;
      setZoom(scale() * Math.exp(-delta * 0.01), event);
    }, {passive: false});
    stage.addEventListener("pointerdown", event => {
      if (view.drag || event.button !== 0 || event.pointerType === "touch" || !stage.classList.contains("is-pannable")) return;
      stage.setPointerCapture(event.pointerId);
      view.drag = {id: event.pointerId, x: stage.scrollLeft + event.clientX, y: stage.scrollTop + event.clientY};
      stage.classList.add("is-panning");
    });
    stage.addEventListener("pointermove", event => {
      if (view.drag?.id !== event.pointerId) return;
      stage.scrollLeft = view.drag.x - event.clientX;
      stage.scrollTop = view.drag.y - event.clientY;
    });
    const endPan = event => {
      if (view.drag?.id !== event.pointerId) return;
      view.drag = undefined;
      stage.classList.remove("is-panning");
    };
    stage.addEventListener("lostpointercapture", endPan);
    stage.addEventListener("pointercancel", endPan);
    if (typeof win.ResizeObserver === "function") {
      const ro = new win.ResizeObserver(() => {
        if (!shell.isConnected || !img.naturalWidth) return;
        if (stage.clientWidth !== view.lastStageW || stage.clientHeight !== view.lastStageH) {
          refresh();
        }
      });
      ro.observe(stage);
    }
    view.refresh = refresh;
    pooledImageView = view;
  }

  const v = pooledImageView;
  if (v.strings !== strings) {
    v.strings = strings;
    v.fit.textContent = strings.fit;
    v.out.title = strings.zoomOut;
    v.out.setAttribute("aria-label", strings.zoomOut);
    v.into.title = strings.zoomIn;
    v.into.setAttribute("aria-label", strings.zoomIn);
    v.actual.textContent = strings.actualSize;
  }
  v.zoom = null;
  v.drag = undefined;
  v.lastStageW = -1;
  v.lastStageH = -1;
  v.fit.setAttribute("aria-pressed", "true");
  v.actual.setAttribute("aria-pressed", "false");
  v.fit.disabled = v.out.disabled = v.into.disabled = v.actual.disabled = true;
  v.percent.textContent = "";
  v.img.style.maxWidth = "100%";
  v.img.style.width = "";
  v.img.alt = name;
  v.stage.classList.remove("is-pannable", "is-panning");
  v.stage.tabIndex = -1;

  const srcUrl = createManagedBlobUrl(bytes, mime);
  docAbortUsed = true;
  const {signal} = docAbort;
  v.img.addEventListener("load", () => {
    v.fit.disabled = v.actual.disabled = v.out.disabled = v.into.disabled = false;
    v.percent.textContent = "100%";
    if (typeof win.requestAnimationFrame === "function") {
      const rafId = win.requestAnimationFrame(() => {
        if (v.shell.isConnected) v.refresh();
      });
      activeCleanups.push(() => win.cancelAnimationFrame(rafId));
    } else {
      v.refresh();
    }
  }, {once: true, signal});
  v.img.addEventListener("error", () => {
    v.img.removeAttribute("src");
    resetPreviewState();
    mountErrorNotice(null, strings);
  }, {once: true, signal});
  if (v.shell.parentNode !== hostElement) hostElement.replaceChildren(v.shell);
  v.img.src = srcUrl;
}

/* ---------- Native Zero-WASM PDF Renderer (Canvas + Selectable Text Layer + Rotation + Zoom) ---------- */
function mountPdf(docData, strings) {
  const shell = node("div", "preview-shell");
  const bar = node("div", "preview-bar");
  const stage = node("div", "doc-stage");
  stage.dataset.previewFormat = "pdf";

  let rotation = 0;
  let zoom = 100;
  let currentPage = 1;
  let scrollRaf = 0;
  const totalPages = docData.pages.length;

  const pageLabel = node("span", "meta-pill", `${currentPage} / ${totalPages}`);
  const zoomLabel = node("span", "meta-pill", `${zoom}%`);

  function rasterizePage(pageBox, pg, deg, swapped, cssW, cssH, scale, dpr) {
    if (pageBox.dataset.rendered === "1") return;
    pageBox.dataset.rendered = "1";
    pageBox.dataset.rotation = String(deg);
    pageBox.style.width = `${cssW}px`;
    pageBox.style.height = `${cssH}px`;

    let canvas = pageBox.querySelector("canvas");
    if (!canvas) {
      if (pooledPdfCanvas && !pooledPdfCanvas.isConnected) {
        canvas = pooledPdfCanvas;
      } else {
        canvas = node("canvas");
        if (!pooledPdfCanvas) pooledPdfCanvas = canvas;
      }
      pageBox.append(canvas);
    }
    canvas.style.width = `${cssW}px`;
    canvas.style.height = `${cssH}px`;
    const targetW = Math.max(1, Math.round(cssW * dpr));
    const targetH = Math.max(1, Math.round(cssH * dpr));
    if (canvas.width !== targetW) canvas.width = targetW;
    if (canvas.height !== targetH) canvas.height = targetH;
    const ctx = canvas.getContext("2d", { alpha: false }) || canvas.getContext("2d");
    if (ctx) {
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.save();
      ctx.scale(dpr * scale, dpr * scale);
      if ("textRendering" in ctx) ctx.textRendering = "optimizeSpeed";
      ctx.fillStyle = "#ffffff";
      ctx.fillRect(0, 0, swapped ? pg.height : pg.width, swapped ? pg.width : pg.height);
      if (deg === 90) { ctx.translate(pg.height, 0); ctx.rotate(Math.PI / 2); }
      else if (deg === 180) { ctx.translate(pg.width, pg.height); ctx.rotate(Math.PI); }
      else if (deg === 270) { ctx.translate(0, pg.width); ctx.rotate(-Math.PI / 2); }

      let lastFill = "#ffffff";
      let lastStroke = "";
      let lastLineWidth = -1;
      let batchFill = null;
      let fillPathOpen = false;
      const flushRectFill = () => {
        if (fillPathOpen) {
          ctx.fill();
          fillPathOpen = false;
          batchFill = null;
        }
      };
      for (const r of pg.rects || []) {
        if (r.fill && !r.stroke) {
          if (r.fill !== batchFill) {
            flushRectFill();
            batchFill = r.fill;
            if (r.fill !== lastFill) { ctx.fillStyle = r.fill; lastFill = r.fill; }
            ctx.beginPath();
            fillPathOpen = true;
          }
          ctx.rect(r.x, r.y, r.w, r.h);
          continue;
        }
        flushRectFill();
        if (r.fill) {
          if (r.fill !== lastFill) { ctx.fillStyle = r.fill; lastFill = r.fill; }
          ctx.fillRect(r.x, r.y, r.w, r.h);
        }
        if (r.stroke) {
          const lw = r.lineWidth || 1;
          if (r.stroke !== lastStroke) { ctx.strokeStyle = r.stroke; lastStroke = r.stroke; }
          if (lw !== lastLineWidth) { ctx.lineWidth = lw; lastLineWidth = lw; }
          ctx.strokeRect(r.x, r.y, r.w, r.h);
        }
      }
      flushRectFill();

      const lines = pg.lines || [];
      if (lines.length > 0) {
        let batchStroke = null;
        let batchWidth = -1;
        let pathOpen = false;
        for (const l of lines) {
          const st = l.stroke || "#111827";
          const lw = l.lineWidth || 1;
          if (st !== batchStroke || lw !== batchWidth) {
            if (pathOpen) ctx.stroke();
            batchStroke = st;
            batchWidth = lw;
            ctx.beginPath();
            if (st !== lastStroke) { ctx.strokeStyle = st; lastStroke = st; }
            if (lw !== lastLineWidth) { ctx.lineWidth = lw; lastLineWidth = lw; }
            pathOpen = true;
          }
          ctx.moveTo(l.x1, l.y1);
          ctx.lineTo(l.x2, l.y2);
        }
        if (pathOpen) ctx.stroke();
      }

      let lastFontSize = -1;
      let lastBold = false;
      let lastItalic = false;
      for (const t of pg.texts || []) {
        const fill = t.color || "#111827";
        if (fill !== lastFill) { ctx.fillStyle = fill; lastFill = fill; }
        const bold = Boolean(t.bold);
        const italic = Boolean(t.italic);
        if (t.fontSize !== lastFontSize || bold !== lastBold || italic !== lastItalic) {
          lastFontSize = t.fontSize;
          lastBold = bold;
          lastItalic = italic;
          ctx.font = `${italic ? "italic " : ""}${bold ? "700 " : ""}${t.fontSize}px Arial, Helvetica, sans-serif`;
        }
        ctx.fillText(t.str, t.x, t.y);
      }
      ctx.restore();
    }

    let textLayer = pageBox.querySelector(".pdf-text-layer");
    if (!textLayer) {
      textLayer = node("div", "pdf-text-layer");
      pageBox.append(textLayer);
    }
    if (textLayer.childElementCount === 0) {
      const tFrag = doc.createDocumentFragment();
      const texts = pg.texts || [];
      if (deg === 0 && texts.length > 0) {
        // Coalesce runs sharing the same horizontal baseline into row spans to avoid fragmented DOM bloat.
        let i = 0;
        while (i < texts.length) {
          const first = texts[i];
          let text = first.str;
          let prevEndX = first.x + (first.w || first.str.length * first.fontSize * 0.52);
          let j = i + 1;
          while (j < texts.length) {
            const nxt = texts[j];
            if (
              Math.abs(nxt.y - first.y) <= 1.2 &&
              Math.abs(nxt.fontSize - first.fontSize) <= 1.0 &&
              nxt.x >= prevEndX - 4
            ) {
              text += (nxt.x - prevEndX > first.fontSize * 0.15 ? " " : "") + nxt.str;
              prevEndX = nxt.x + (nxt.w || nxt.str.length * nxt.fontSize * 0.52);
              j++;
            } else {
              break;
            }
          }
          const span = node("span", "", text);
          const fs = Math.max(6, first.fontSize * scale);
          const st = span.style;
          st.fontSize = `${fs}px`;
          st.left = `${first.x * scale}px`;
          st.top = `${Math.max(0, (first.y - first.fontSize * 0.85) * scale)}px`;
          tFrag.append(span);
          i = j;
        }
      } else {
        for (const t of texts) {
          const span = node("span", "", t.str);
          const fs = Math.max(6, t.fontSize * scale);
          const st = span.style;
          st.fontSize = `${fs}px`;
          if (deg === 90) {
            st.left = `${(pg.height - t.y) * scale}px`;
            st.top = `${t.x * scale}px`;
            st.transform = "rotate(90deg)";
          } else if (deg === 180) {
            st.left = `${(pg.width - t.x) * scale}px`;
            st.top = `${(pg.height - t.y) * scale}px`;
            st.transform = "rotate(180deg)";
          } else {
            st.left = `${t.y * scale}px`;
            st.top = `${(pg.width - t.x) * scale}px`;
            st.transform = "rotate(-90deg)";
          }
          tFrag.append(span);
        }
      }
      textLayer.append(tFrag);
    }
  }

  const PAGE_GAP = 14;
  const mountedPages = new Map();
  let trackEl = null;
  let renderScale = 1;
  let renderDpr = 1;
  let baseW = 612;
  let baseH = 792;
  let baseDeg = 0;
  let pageStride = 806;

  function mountAndRenderPage(idx) {
    if (idx < 0 || idx >= totalPages || !trackEl) return;
    let pageBox = mountedPages.get(idx);
    if (!pageBox) {
      pageBox = node("div", "pdf-page-shell");
      pageBox.dataset.pageIndex = String(idx + 1);
      pageBox.dataset.rotation = String(baseDeg);
      pageBox.style.top = `${idx * pageStride}px`;
      pageBox.style.width = `${baseW}px`;
      pageBox.style.height = `${baseH}px`;
      mountedPages.set(idx, pageBox);
      trackEl.append(pageBox);
    }
    if (pageBox.dataset.rendered === "1") return;
    const pg = docData.pages[idx];
    if (!pg) return;
    const deg = (pg.rotate + rotation + 360) % 360;
    const swapped = deg === 90 || deg === 270;
    const cssW = Math.round((swapped ? pg.height : pg.width) * renderScale);
    const cssH = Math.round((swapped ? pg.width : pg.height) * renderScale);
    rasterizePage(pageBox, pg, deg, swapped, cssW, cssH, renderScale, renderDpr);
  }

  function syncVisiblePages(initial = false) {
    scrollRaf = 0;
    if (!trackEl || totalPages === 0) return;
    const viewTop = stage.scrollTop;
    const viewH = stage.clientHeight || 900;
    const startIdx = initial
      ? Math.min(totalPages - 1, Math.max(0, currentPage - 1))
      : Math.max(0, Math.floor((viewTop - 200) / pageStride));
    const endIdx = initial
      ? startIdx
      : Math.min(totalPages - 1, Math.floor((viewTop + viewH + 200) / pageStride));
    const keepStart = Math.max(0, Math.floor((viewTop - 1600) / pageStride));
    const keepEnd = Math.min(totalPages - 1, Math.floor((viewTop + viewH + 1600) / pageStride));
    for (const [idx, box] of mountedPages) {
      if (idx < keepStart || idx > keepEnd) {
        box.remove();
        mountedPages.delete(idx);
      }
    }
    for (let idx = startIdx; idx <= endIdx; idx++) {
      mountAndRenderPage(idx);
    }
    if (!initial) {
      const visiblePage = Math.min(totalPages, Math.max(1, Math.floor((viewTop + viewH * 0.25) / pageStride) + 1));
      if (visiblePage !== currentPage) {
        currentPage = visiblePage;
        pageLabel.textContent = `${currentPage} / ${totalPages}`;
      }
    }
  }

  function onStageScroll() {
    if (!scrollRaf) scrollRaf = requestAnimationFrame(() => syncVisiblePages(false));
  }
  stage.addEventListener("scroll", onStageScroll, { passive: true });
  activeCleanups.push(() => {
    stage.removeEventListener("scroll", onStageScroll);
    if (scrollRaf) { cancelAnimationFrame(scrollRaf); scrollRaf = 0; }
    mountedPages.clear();
  });

  function renderPages() {
    if (scrollRaf) { cancelAnimationFrame(scrollRaf); scrollRaf = 0; }
    mountedPages.clear();
    stage.replaceChildren();
    stage.dataset.totalPages = String(totalPages);
    renderDpr = Math.min(2, win.devicePixelRatio || 1);
    renderScale = zoom / 100;
    const first = docData.pages[0];
    baseDeg = ((first?.rotate ?? 0) + rotation + 360) % 360;
    const baseSwapped = baseDeg === 90 || baseDeg === 270;
    baseW = Math.round(((baseSwapped ? first?.height : first?.width) || 612) * renderScale);
    baseH = Math.round(((baseSwapped ? first?.width : first?.height) || 792) * renderScale);
    pageStride = baseH + PAGE_GAP;
    trackEl = node("div", "pdf-virtual-track");
    trackEl.style.height = `${Math.max(baseH, totalPages * pageStride - PAGE_GAP)}px`;
    trackEl.style.minWidth = `${baseW}px`;
    stage.append(trackEl);
    syncVisiblePages(true);
    pageLabel.textContent = `${currentPage} / ${totalPages}`;
    zoomLabel.textContent = `${zoom}%`;
  }

  function jumpPage(next) {
    currentPage = Math.min(totalPages, Math.max(1, next));
    pageLabel.textContent = `${currentPage} / ${totalPages}`;
    stage.scrollTop = (currentPage - 1) * pageStride;
    syncVisiblePages(true);
  }

  bar.append(
    iconButton("‹", strings.prevPage, () => jumpPage(currentPage - 1)),
    pageLabel,
    iconButton("›", strings.nextPage, () => jumpPage(currentPage + 1)),
    iconButton("↺", strings.rotateLeft, () => { rotation = (rotation + 270) % 360; renderPages(); }),
    iconButton("↻", strings.rotateRight, () => { rotation = (rotation + 90) % 360; renderPages(); }),
    node("span", "spacer"),
    iconButton("−", strings.zoomOut, () => { zoom = Math.max(25, zoom - 25); renderPages(); }),
    zoomLabel,
    iconButton("+", strings.zoomIn, () => { zoom = Math.min(400, zoom + 25); renderPages(); }),
    makeButton(strings.fit, () => {
      const first = docData.pages[0];
      if (first && stage.clientWidth > 64) {
        zoom = Math.max(25, Math.min(400, Math.round(((stage.clientWidth - 40) / first.width) * 100)));
        renderPages();
      }
    }),
  );

  shell.append(bar, stage);
  renderPages();
  hostElement.replaceChildren(shell);
}

/* ---------- Direct OOXML (.docx / .pptx) Paginated Renderer ---------- */
function appendRuns(parent, runs) {
  for (const r of runs) {
    const span = node("span", "", r.text);
    if (r.bold) span.style.fontWeight = "700";
    if (r.italic) span.style.fontStyle = "italic";
    if (r.underline) span.style.textDecoration = "underline";
    if (r.strike) span.style.textDecoration = r.underline ? "underline line-through" : "line-through";
    if (r.code) span.style.fontFamily = "ui-monospace, monospace";
    if (r.color) span.style.color = r.color;
    parent.append(span);
  }
}

function mountOoxmlDoc(docData, strings) {
  const shell = node("div", "preview-shell");
  const bar = node("div", "preview-bar");
  const stage = node("div", "doc-stage");
  stage.dataset.previewFormat = docData.kind;

  const mediaUrls = new Map();
  for (const [id, entry] of Object.entries(docData.media || {})) {
    if (entry?.bytes instanceof Uint8Array) {
      mediaUrls.set(id, createManagedBlobUrl(entry.bytes, entry.mime));
    }
  }

  let zoom = 100;
  let current = 1;
  const total = docData.kind === "docx" ? docData.pages.length : docData.slides.length;
  const pageLabel = node("span", "meta-pill", `${current} / ${total}`);
  const zoomLabel = node("span", "meta-pill", `${zoom}%`);

  const frag = doc.createDocumentFragment();
  if (docData.kind === "docx") {
    docData.pages.forEach((blocks, idx) => {
      const page = node("section", "ooxml-page");
      page.dataset.pageIndex = String(idx + 1);
      for (const blk of blocks) {
        if (blk.kind === "heading") {
          const h = node(`h${Math.min(6, Math.max(1, blk.level))}`);
          appendRuns(h, blk.runs);
          page.append(h);
        } else if (blk.kind === "paragraph") {
          const p = node("p");
          appendRuns(p, blk.runs);
          page.append(p);
        } else if (blk.kind === "listItem") {
          const p = node("p");
          p.style.paddingInlineStart = `${16 + blk.level * 14}px`;
          p.textContent = "• ";
          appendRuns(p, blk.runs);
          page.append(p);
        } else if (blk.kind === "table") {
          const tbl = node("table");
          for (const row of blk.rows) {
            const tr = node("tr");
            for (const cell of row) tr.append(node("td", "", cell));
            tbl.append(tr);
          }
          page.append(tbl);
        } else if (blk.kind === "image" && mediaUrls.has(blk.mediaId)) {
          const img = node("img");
          img.src = mediaUrls.get(blk.mediaId);
          img.alt = "";
          page.append(img);
        }
      }
      frag.append(page);
    });
  } else {
    for (const slide of docData.slides) {
      const card = node("section", "ooxml-page pptx-slide");
      card.dataset.pageIndex = String(slide.index);
      card.append(node("h2", "", slide.title));
      for (const blk of slide.blocks) {
        const p = node("p", "", blk.text);
        if (blk.level > 0) p.style.paddingInlineStart = `${blk.level * 16}px`;
        card.append(p);
      }
      for (const tblRows of slide.tables || []) {
        const tbl = node("table");
        for (const r of tblRows) {
          const tr = node("tr");
          for (const c of r) tr.append(node("td", "", c));
          tbl.append(tr);
        }
        card.append(tbl);
      }
      for (const mid of slide.images || []) {
        if (mediaUrls.has(mid)) {
          const img = node("img");
          img.src = mediaUrls.get(mid);
          img.alt = "";
          card.append(img);
        }
      }
      frag.append(card);
    }
  }
  stage.append(frag);

  function applyZoom() {
    zoomLabel.textContent = `${zoom}%`;
    for (const card of stage.querySelectorAll(".ooxml-page")) {
      card.style.zoom = `${zoom}%`;
    }
  }
  function jump(next) {
    current = Math.min(total, Math.max(1, next));
    pageLabel.textContent = `${current} / ${total}`;
    stage.querySelector(`[data-page-index="${current}"]`)?.scrollIntoView({ block: "start" });
  }

  bar.append(
    iconButton("‹", strings.prevPage, () => jump(current - 1)),
    pageLabel,
    iconButton("›", strings.nextPage, () => jump(current + 1)),
    node("span", "spacer"),
    iconButton("−", strings.zoomOut, () => { zoom = Math.max(25, zoom - 25); applyZoom(); }),
    zoomLabel,
    iconButton("+", strings.zoomIn, () => { zoom = Math.min(400, zoom + 25); applyZoom(); }),
    makeButton("100%", () => { zoom = 100; applyZoom(); }),
  );

  shell.append(bar, stage);
  hostElement.replaceChildren(shell);
}

/* ---------- Spreadsheet ---------- */
function columnName(index) {
  let name = "";
  for (let n = index + 1; n; n = Math.floor((n - 1) / 26)) {
    name = String.fromCharCode(65 + (n - 1) % 26) + name;
  }
  return name;
}

function worksheetIndex(index, jumps) {
  if (!jumps) return index;
  let low = 0, high = jumps.length;
  while (low < high) {
    const middle = (low + high) >>> 1;
    if (jumps[middle][0] <= index) low = middle + 1;
    else high = middle;
  }
  return low ? index + jumps[low - 1][1] : index;
}

function mountSheet(sheets, strings) {
  setSheetHostClass(true);
  const toolbar = node("div", "sheet-toolbar");
  const address = node("b"), value = node("output");
  const notice = node("div", "sheet-formula-notice", strings.formulaWarn);
  notice.id = "formula-notice";
  notice.setAttribute("role", "note");

  let zoomPct = 100;
  const zoomWrap = node("div", "sheet-zoom");
  const zoomReadout = node("span", "meta-pill", "100%");
  const applySheetZoom = next => {
    zoomPct = Math.min(400, Math.max(25, next));
    zoomReadout.textContent = `${zoomPct}%`;
    grid.style.zoom = `${zoomPct}%`;
  };
  zoomWrap.append(
    iconButton("−", strings.zoomOut, () => applySheetZoom(zoomPct - 25)),
    zoomReadout,
    iconButton("+", strings.zoomIn, () => applySheetZoom(zoomPct + 25)),
  );

  const grid = node("div", "grid"), canvas = node("div", "canvas");
  grid.tabIndex = 0;
  grid.setAttribute("role", "grid");
  grid.setAttribute("aria-readonly", "true");
  grid.setAttribute("aria-multiselectable", "true");
  grid.append(canvas);
  if (sheets.length > 1) {
    const tabs = node("select");
    tabs.setAttribute("aria-label", strings.sheet);
    for (const entry of sheets) tabs.append(node("option", "", entry.name));
    tabs.addEventListener("change", () => display(tabs.selectedIndex));
    toolbar.append(tabs);
  }
  toolbar.append(address, value, zoomWrap);
  const initialHostWidth = hostElement.clientWidth || 720;
  const initialHostHeight = Math.max(240, (hostElement.clientHeight || 560) - 42);
  let mountedToHost = false;
  const rowHeight = 28, gutter = 52;
  let columnWidth, firstColumn, lastColumn, firstRow, lastRow;
  let sheet, height, columns, row = 0, col = 0, anchorRow = 0, anchorCol = 0, scheduled = 0;
  let activeCellEl = null;

  function gridText(r, c) {
    const cell = sheet.rows[r]?.[c];
    return cell?.text ?? cell ?? "";
  }

  function highlight(range, freshDraw = false) {
    let previous = null;
    if (!freshDraw) {
      previous = activeCellEl && activeCellEl.isConnected ? activeCellEl : canvas.querySelector(".cell[id]");
      previous?.removeAttribute("id");
    }
    const active =
      freshDraw
        ? activeCellEl
        : canvas.querySelector(`[data-row="${row}"][data-col="${col}"]`);
    activeCellEl = active;
    if (active) {
      active.id = address.textContent;
      grid.setAttribute("aria-activedescendant", active.id);
    } else grid.removeAttribute("aria-activedescendant");
    if (!range) {
      previous?.removeAttribute("aria-selected");
      active?.setAttribute("aria-selected", "true");
      return;
    }
    const top = Math.min(row, anchorRow), bottom = Math.max(row, anchorRow);
    const left = Math.min(col, anchorCol), right = Math.max(col, anchorCol);
    for (const cell of canvas.querySelectorAll('[role="gridcell"]')) {
      const r = Number(cell.dataset.row), c = Number(cell.dataset.col);
      if (r >= top && r <= bottom && c >= left && c <= right) cell.setAttribute("aria-selected", "true");
      else cell.removeAttribute("aria-selected");
    }
  }

  function draw() {
    scheduled = 0;
    const gridW = mountedToHost ? grid.clientWidth : initialHostWidth;
    const gridH = mountedToHost ? grid.clientHeight : initialHostHeight;
    const space = Math.max(96, gridW - gutter);
    const width = Math.max(96, space / Math.max(1, Math.round(space / 112)));
    const startCol = Math.max(0, Math.floor(grid.scrollLeft / width));
    const endCol = Math.min(columns, Math.ceil((grid.scrollLeft + space) / width));
    const startRow = Math.max(1, 1 + Math.floor(grid.scrollTop / rowHeight));
    const endRow = Math.min(height, Math.ceil((grid.scrollTop + gridH) / rowHeight) - 1);
    if (columnWidth === width && firstColumn === startCol && lastColumn === endCol &&
        firstRow === startRow && lastRow === endRow) return;
    if (columnWidth !== width) {
      columnWidth = width;
      canvas.style.setProperty("--column-width", width + "px");
      canvas.style.width = gutter + columns * width + "px";
    }
    firstColumn = startCol;
    lastColumn = endCol;
    firstRow = startRow;
    lastRow = endRow;
    activeCellEl = null;
    const colSources = new Array(endCol - startCol);
    const colNames = new Array(endCol - startCol);
    const colAria = new Array(endCol - startCol);
    const colLefts = new Array(endCol - startCol);
    for (let c = startCol; c < endCol; c++) {
      const k = c - startCol;
      const sourceCol = worksheetIndex(c, sheet.columnJumps);
      colSources[k] = sourceCol;
      colNames[k] = columnName(sourceCol);
      colAria[k] = String(sourceCol + 2);
      colLefts[k] = gutter + c * columnWidth + "px";
    }
    const styles = sheet.styles;
    const visible = doc.createDocumentFragment();
    function drawRow(r) {
      const header = r === -1;
      const sourceRow = header ? -1 : worksheetIndex(r, sheet.rowJumps);
      const line = node("div", header ? "row letters" : r === 0 ? "row frozen" : "row");
      line.setAttribute("role", "row");
      line.setAttribute("aria-rowindex", String(sourceRow + 2));
      if (r > 0) line.style.top = (r + 1) * rowHeight + "px";
      const index = node("span", "cell index", header ? "" : sourceRow + 1);
      index.setAttribute("role", header ? "columnheader" : "rowheader");
      line.append(index);
      const cellRole = header ? "columnheader" : "gridcell";
      const rowStr = header ? "" : String(r);
      for (let c = startCol; c < endCol; c++) {
        const k = c - startCol;
        const sourceCol = colSources[k];
        const cell = node("span", "cell", header ? colNames[k] : gridText(sourceRow, sourceCol));
        cell.setAttribute("role", cellRole);
        cell.setAttribute("aria-colindex", colAria[k]);
        cell.style.left = colLefts[k];
        if (!header) {
          cell.dataset.row = rowStr;
          cell.dataset.col = String(c);
          if (r === row && c === col) activeCellEl = cell;
          const st = styles?.[`${sourceRow}:${sourceCol}`];
          if (st) {
            if (st.b) cell.style.fontWeight = "700";
            if (st.i) cell.style.fontStyle = "italic";
            if (st.a) cell.style.textAlign = st.a;
            if (st.bg) cell.style.backgroundColor = st.bg;
          }
        }
        line.append(cell);
      }
      visible.append(line);
    }
    drawRow(-1);
    if (height) drawRow(0);
    for (let r = startRow; r < endRow; r++) drawRow(r);
    canvas.replaceChildren(visible);
    highlight(row !== anchorRow || col !== anchorCol, true);
  }

  function redraw() {
    if (!scheduled) scheduled = requestAnimationFrame(draw);
  }
  function describeSelection() {
    if (!height || !columns) {
      address.textContent = "";
      value.textContent = strings.empty;
      return;
    }
    const sourceRow = worksheetIndex(row, sheet.rowJumps), sourceCol = worksheetIndex(col, sheet.columnJumps);
    address.textContent = columnName(sourceCol) + (sourceRow + 1);
    const cell = sheet.rows[sourceRow]?.[sourceCol];
    value.textContent = cell?.formula ?? cell ?? "";
  }
  function select(r, c, extend) {
    if (!height || !columns) return;
    const hadRange = row !== anchorRow || col !== anchorCol;
    row = Math.min(height - 1, Math.max(0, r));
    col = Math.min(columns - 1, Math.max(0, c));
    if (!extend) { anchorRow = row; anchorCol = col; }
    describeSelection();
    const left = col * columnWidth, top = (row + 1) * rowHeight;
    if (left < grid.scrollLeft) grid.scrollLeft = left;
    else if (left + columnWidth + gutter > grid.scrollLeft + grid.clientWidth) grid.scrollLeft = left + columnWidth + gutter - grid.clientWidth;
    if (row && top < grid.scrollTop + 2 * rowHeight) grid.scrollTop = top - 2 * rowHeight;
    else if (top + rowHeight > grid.scrollTop + grid.clientHeight) grid.scrollTop = top + rowHeight - grid.clientHeight;
    highlight(extend || hadRange);
  }
  function display(index) {
    sheet = sheets[index];
    notice.hidden = !sheet.hasFormulas;
    if (sheet.hasFormulas) grid.setAttribute("aria-describedby", notice.id);
    else grid.removeAttribute("aria-describedby");
    height = sheet.height - (sheet.rowJumps?.at(-1)[1] ?? 0);
    columns = sheet.columns - (sheet.columnJumps?.at(-1)[1] ?? 0);
    grid.setAttribute("aria-label", sheet.name);
    grid.setAttribute("aria-rowcount", String(sheet.height + 1));
    grid.setAttribute("aria-colcount", String(sheet.columns + 1));
    canvas.style.height = (height + 1) * rowHeight + "px";
    columnWidth = undefined;
    if (grid.scrollTop !== 0 || grid.scrollLeft !== 0) grid.scrollTo(0, 0);
    row = col = anchorRow = anchorCol = 0;
    describeSelection();
    if (scheduled) cancelAnimationFrame(scheduled);
    draw();
  }
  grid.addEventListener("scroll", redraw, { passive: true });
  const sheetResize = new ResizeObserver(redraw);
  sheetResize.observe(grid);
  activeCleanups.push(() => {
    sheetResize.disconnect();
    if (scheduled) cancelAnimationFrame(scheduled);
  });
  grid.addEventListener("click", event => {
    const cell = event.target.closest('[role="gridcell"]');
    if (cell) {
      grid.focus({ preventScroll: true });
      select(Number(cell.dataset.row), Number(cell.dataset.col), event.shiftKey);
    }
  });
  grid.addEventListener("keydown", event => {
    let r = row, c = col;
    const end = event.ctrlKey || event.metaKey;
    switch (event.key) {
      case "ArrowUp": r = end ? 0 : r - 1; break;
      case "ArrowDown": r = end ? height - 1 : r + 1; break;
      case "ArrowLeft": c = end ? 0 : c - 1; break;
      case "ArrowRight": c = end ? columns - 1 : c + 1; break;
      case "Home": c = 0; if (end) r = 0; break;
      case "End": c = columns - 1; if (end) r = height - 1; break;
      case "PageUp": r -= Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
      case "PageDown": r += Math.max(1, Math.floor(grid.clientHeight / rowHeight) - 2); break;
      default: return;
    }
    event.preventDefault();
    select(r, c, event.shiftKey);
  });
  doc.addEventListener(
    "copy",
    event => {
      if (!height || !columns || doc.activeElement !== grid || !event.clipboardData) return;
      const lines = [];
      const range = row !== anchorRow || col !== anchorCol;
      for (let r = Math.min(row, anchorRow); r <= Math.max(row, anchorRow); r++) {
        const fields = [];
        const sourceRow = worksheetIndex(r, sheet.rowJumps);
        for (let c = Math.min(col, anchorCol); c <= Math.max(col, anchorCol); c++) {
          const text = gridText(sourceRow, worksheetIndex(c, sheet.columnJumps));
          fields.push(range && /["\t\r\n]/.test(text) ? '"' + text.replaceAll('"', '""') + '"' : text);
        }
        lines.push(fields.join("\t"));
      }
      event.clipboardData.setData("text/plain", lines.join("\n"));
      event.preventDefault();
    },
    { signal: (docAbortUsed = true, docAbort.signal) },
  );
  display(0);
  hostElement.replaceChildren(toolbar, notice, grid);
  mountedToHost = true;
}

function openWorkerSheet(bytes, parser, format, strings) {
  const notice = node("p", "notice", strings.loading);
  notice.setAttribute("role", "status");
  hostElement.append(notice);
  const url = URL.createObjectURL(parser);
  let worker, timer;
  let closed = false;
  function close() {
    if (closed) return;
    closed = true;
    clearTimeout(timer);
    worker?.terminate();
    URL.revokeObjectURL(url);
    win.removeEventListener("pagehide", close);
  }
  activeCleanups.push(close);
  function fail(reason) {
    if (closed) return;
    close();
    notice.textContent = strings[reason] ?? strings.invalid;
  }
  try {
    worker = new Worker(url, { name: "preview-parser" });
    worker.onmessage = ({ data }) => {
      if (closed) return;
      if (data.error) { fail(data.error); return; }
      close();
      mountSheet(data.sheets, strings);
    };
    worker.onerror = worker.onmessageerror = () => fail("invalid");
    timer = setTimeout(() => fail("timeout"), 15_000);
    win.addEventListener("pagehide", close, { once: true });
    worker.postMessage({ bytes, format }, [bytes.buffer]);
  } catch { fail("invalid"); }
}

  function setTheme(theme) {
    const next = theme === "light" || theme === "dark" ? theme : "";
    if (isDocumentBody) {
      if (next && doc.documentElement.style.colorScheme !== next) {
        doc.documentElement.style.colorScheme = next;
      }
    } else if (hostElement.style.colorScheme !== next) {
      hostElement.style.colorScheme = next;
    }
  }

  function render(payload) {
    const { theme, pathKey, bytes: received, mime, name, locale, parser, format, assets, line } = payload ?? {};
    if (theme === "light" || theme === "dark") setTheme(theme);
    const bytes = received ?? frameByteCache.get(pathKey);
    if (!(bytes instanceof Uint8Array)) return;
    if (pathKey !== undefined && received) frameByteCache.set(pathKey, received);
    resetPreviewState();
    const resolvedLang = locale === "zh-CN" ? "zh-CN" : "en";
    if (isDocumentBody) doc.documentElement.lang = resolvedLang;
    else hostElement.lang = resolvedLang;
    const strings = labels[resolvedLang];
    const ext = /\.([a-z0-9]+)$/i.exec(name || "")?.[1]?.toLowerCase() || "";

    const gen = renderGeneration;
    if (format === "pdf") {
      if (cachedPdfParser) {
        try { mountPdf(cachedPdfParser.readPdf(bytes), strings); } catch (error) { mountErrorNotice(error, strings); }
        return;
      }
      void import("./pdf-parser.js").then(mod => {
        cachedPdfParser = mod;
        if (gen !== renderGeneration) return;
        try { mountPdf(mod.readPdf(bytes), strings); } catch (error) { mountErrorNotice(error, strings); }
      }, error => { if (gen === renderGeneration) mountErrorNotice(error, strings); });
      return;
    } else if (format === "docx" || format === "pptx") {
      if (cachedOpenXmlDoc) {
        try { mountOoxmlDoc((format === "docx" ? cachedOpenXmlDoc.readDocx : cachedOpenXmlDoc.readPptx)(bytes), strings); }
        catch (error) { mountErrorNotice(error, strings); }
        return;
      }
      void import("./openxml-doc.js").then(mod => {
        cachedOpenXmlDoc = mod;
        if (gen !== renderGeneration) return;
        try { mountOoxmlDoc((format === "docx" ? mod.readDocx : mod.readPptx)(bytes), strings); }
        catch (error) { mountErrorNotice(error, strings); }
      }, error => { if (gen === renderGeneration) mountErrorNotice(error, strings); });
      return;
    } else if (format === "xlsx") {
      if (cachedOpenXmlSheet && cachedWorkbookLayout) {
        try { mountSheet(cachedOpenXmlSheet.readOpenXml(bytes, cachedWorkbookLayout.MAX_SHEET_CELLS), strings); }
        catch (error) { mountErrorNotice(error, strings); }
        return;
      }
      void Promise.all([import("./openxml-sheet.js"), import("./workbook-layout.js")]).then(([sheetMod, layoutMod]) => {
        cachedOpenXmlSheet = sheetMod;
        cachedWorkbookLayout = layoutMod;
        if (gen !== renderGeneration) return;
        try { mountSheet(sheetMod.readOpenXml(bytes, layoutMod.MAX_SHEET_CELLS), strings); }
        catch (error) { mountErrorNotice(error, strings); }
      }, error => { if (gen === renderGeneration) mountErrorNotice(error, strings); });
      return;
    } else if (format === "csv" || format === "tsv") {
      if (cachedDelimitedSheet && cachedWorkbookLayout) {
        try { mountSheet(cachedDelimitedSheet.readDelimited(bytes, format, cachedWorkbookLayout.MAX_SHEET_CELLS), strings); }
        catch (error) { mountErrorNotice(error, strings); }
        return;
      }
      void Promise.all([import("./delimited-sheet.js"), import("./workbook-layout.js")]).then(([sheetMod, layoutMod]) => {
        cachedDelimitedSheet = sheetMod;
        cachedWorkbookLayout = layoutMod;
        if (gen !== renderGeneration) return;
        try { mountSheet(sheetMod.readDelimited(bytes, format, layoutMod.MAX_SHEET_CELLS), strings); }
        catch (error) { mountErrorNotice(error, strings); }
      }, error => { if (gen === renderGeneration) mountErrorNotice(error, strings); });
      return;
    } else if (parser instanceof Blob) {
      openWorkerSheet(pathKey !== undefined ? bytes.slice() : bytes, parser, format, strings);
    } else if (typeof mime === "string" && mime.startsWith("image/")) {
      mountImage(bytes, mime, name, strings);
    } else if (ext === "md" || ext === "markdown" || ext === "mdx") {
      mountMarkdown(new TextDecoder().decode(bytes), strings, assets);
    } else if (ext === "html" || ext === "htm") {
      const decodedHtml = new TextDecoder().decode(bytes);
      mountHtml(DOMPurify, decodedHtml, strings, name, assets);
      if (line) revealLine?.(line);
      return;
    } else if (ext === "diff" || ext === "patch") {
      mountDiff(new TextDecoder().decode(bytes), name, strings);
    } else if (mime === "text/plain" || typeof mime === "string") {
      mountCode(new TextDecoder().decode(bytes), name, strings);
    }
    if (line) revealLine?.(line);
  }

  return {
    render,
    reset: resetPreviewState,
    setTheme,
    revealLine(line) { revealLine?.(line); },
    forget(pathKey) { frameByteCache.delete(pathKey); },
    dispose() {
      resetPreviewState();
      frameByteCache.clear();
      win.removeEventListener("pagehide", revokeManagedBlobUrls);
    },
  };
}

if (typeof window !== "undefined" && window !== window.top && location.pathname === "/preview-local.html") {
  const renderer = createLocalPreviewRenderer(document.body);
  window.addEventListener("message", function receive(event) {
    if (event.source !== parent) return;
    const data = event.data ?? {};
    if (data.type === "reset") {
      renderer.reset();
      return;
    }
    if (data.theme === "light" || data.theme === "dark") renderer.setTheme(data.theme);
    if (data.type === "theme") return;
    if (data.type === "line") return renderer.revealLine(data.line);
    if (data.type === "forget") {
      renderer.forget(data.pathKey);
      return;
    }
    renderer.render(data);
  });
}
