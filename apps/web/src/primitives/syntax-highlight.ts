/** Single-pass O(n) syntax tokenizer and zero-DOM-bloat CSS Custom Highlight API helper. */

export type TokenKind = "kw" | "str" | "cmt" | "num" | "typ" | "tag" | "add" | "del";

export interface SyntaxToken {
  readonly kind: TokenKind;
  readonly start: number;
  readonly end: number;
}

const KEYWORDS_C_LIKE = new Set([
  "as", "async", "await", "break", "case", "catch", "class", "const", "continue", "crate",
  "default", "def", "del", "do", "dyn", "elif", "else", "enum", "export", "extends", "extern",
  "false", "finally", "fn", "for", "from", "func", "function", "go", "if", "impl", "import",
  "in", "instanceof", "interface", "is", "lambda", "let", "loop", "match", "mod", "move",
  "mut", "namespace", "new", "nil", "None", "not", "null", "or", "package", "pass", "private",
  "protected", "pub", "public", "raise", "readonly", "ref", "return", "self", "Self", "static",
  "struct", "super", "switch", "this", "throw", "trait", "true", "True", "False", "try",
  "type", "typeof", "undefined", "unsafe", "use", "var", "void", "where", "while", "with", "yield",
]);

const maxLineLength = 1000;

const EXT_TO_LANG: Record<string, string> = {
  diff: "diff", patch: "diff",
  typescript: "ts", javascript: "js", rust: "rust", python: "python", shell: "sh",
  ts: "ts", tsx: "ts", mts: "ts", cts: "ts",
  js: "js", jsx: "js", mjs: "js", cjs: "js",
  rs: "rust",
  py: "python",
  go: "go",
  c: "c", h: "c", cc: "c", cpp: "c", hpp: "c",
  java: "java", kt: "java", cs: "java",
  json: "json", jsonc: "json",
  toml: "toml", yaml: "yaml", yml: "yaml",
  css: "css", scss: "css",
  html: "html", htm: "html", xml: "html", svg: "html",
  sh: "sh", bash: "sh", zsh: "sh",
  sql: "sql",
  md: "md", markdown: "md",
};

export function languageFromPath(filePath?: string | null): string {
  if (!filePath) return "text";
  const ext = /\.([a-z0-9]+)$/i.exec(filePath)?.[1]?.toLowerCase();
  return (ext && EXT_TO_LANG[ext]) || "text";
}

const CHAR_FLAGS = new Uint8Array(128);
for (let c = 48; c <= 57; c++) CHAR_FLAGS[c] = (CHAR_FLAGS[c] ?? 0) | 1 | 2 | 4;
for (let c = 65; c <= 90; c++) CHAR_FLAGS[c] = (CHAR_FLAGS[c] ?? 0) | 1 | 4 | (c <= 70 ? 2 : 0);
for (let c = 97; c <= 122; c++) CHAR_FLAGS[c] = (CHAR_FLAGS[c] ?? 0) | 1 | 4 | 8 | (c <= 102 ? 2 : 0);
CHAR_FLAGS[95] = (CHAR_FLAGS[95] ?? 0) | 1 | 2 | 4; // '_'
CHAR_FLAGS[45] = (CHAR_FLAGS[45] ?? 0) | 1; // '-'
CHAR_FLAGS[46] = (CHAR_FLAGS[46] ?? 0) | 2; // '.'
CHAR_FLAGS[120] = (CHAR_FLAGS[120] ?? 0) | 2; // 'x'
CHAR_FLAGS[88] = (CHAR_FLAGS[88] ?? 0) | 2; // 'X'
CHAR_FLAGS[36] = (CHAR_FLAGS[36] ?? 0) | 4; // '$'

function isIdentStart(ch: number): boolean {
  return (ch >= 65 && ch <= 90) || (ch >= 97 && ch <= 122) || ch === 95 || ch === 36;
}

function isDigit(ch: number): boolean {
  return ch >= 48 && ch <= 57;
}

export function tokenizeLine(line: string, lang: string): SyntaxToken[] {
  if (!line || lang === "text") return [];
  const tokens: SyntaxToken[] = [];
  const len = line.length;
  if (lang === "diff") {
    const kind = line.startsWith("@@") || line.startsWith("diff ") ? "kw"
      : line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : undefined;
    return kind ? [{kind, start:0, end:len}] : [];
  }
  const hashComment = lang === "python" || lang === "sh" || lang === "toml" || lang === "yaml";
  const slashComment = !hashComment && lang !== "html" && lang !== "md";

  if (lang === "md") {
    if (/^\s*#{1,6}\s/.test(line)) {
      tokens.push({ kind: "kw", start: 0, end: len });
      return tokens;
    }
    if (/^\s*```/.test(line)) {
      tokens.push({ kind: "cmt", start: 0, end: len });
      return tokens;
    }
  }

  let i = 0;
  while (i < len) {
    const ch = line.charCodeAt(i);
    // Line comments
    if (slashComment && ch === 47 && line.charCodeAt(i + 1) === 47) {
      tokens.push({ kind: "cmt", start: i, end: len });
      break;
    }
    if (slashComment && ch === 47 && line.charCodeAt(i + 1) === 42) {
      const close = line.indexOf("*/", i + 2);
      const end = close >= 0 ? close + 2 : len;
      tokens.push({ kind: "cmt", start: i, end });
      i = end;
      continue;
    }
    if (hashComment && ch === 35) {
      tokens.push({ kind: "cmt", start: i, end: len });
      break;
    }
    if (lang === "sql" && ch === 45 && line.charCodeAt(i + 1) === 45) {
      tokens.push({ kind: "cmt", start: i, end: len });
      break;
    }
    // HTML / XML tags
    if (lang === "html" && ch === 60) {
      let j = i + 1;
      if (line.charCodeAt(j) === 47) j++;
      if (isIdentStart(line.charCodeAt(j))) {
        while (j < len) {
          const cj = line.charCodeAt(j);
          if (cj >= 128 || ((CHAR_FLAGS[cj] ?? 0) & 1) === 0) break;
          j++;
        }
        tokens.push({ kind: "tag", start: i, end: j });
        i = j;
        continue;
      }
    }
    // Strings ("..." '...' `...`)
    if (ch === 34 || ch === 39 || ch === 96) {
      const quote = ch;
      let j = i + 1;
      while (j < len) {
        const c = line.charCodeAt(j);
        if (c === 92) {
          j += 2;
          continue;
        }
        if (c === quote) {
          j++;
          break;
        }
        j++;
      }
      tokens.push({ kind: "str", start: i, end: Math.min(j, len) });
      i = j;
      continue;
    }
    // Numbers
    if (isDigit(ch)) {
      let j = i + 1;
      while (j < len) {
        const cj = line.charCodeAt(j);
        if (cj >= 128 || ((CHAR_FLAGS[cj] ?? 0) & 2) === 0) break;
        j++;
      }
      tokens.push({ kind: "num", start: i, end: j });
      i = j;
      continue;
    }
    // Identifiers / keywords / PascalCase types
    if (isIdentStart(ch)) {
      let j = i + 1;
      let hasLower = false;
      while (j < len) {
        const cj = line.charCodeAt(j);
        const fl = cj < 128 ? (CHAR_FLAGS[cj] ?? 0) : 0;
        if ((fl & 4) === 0) break;
        if ((fl & 8) !== 0) hasLower = true;
        j++;
      }
      const word = line.slice(i, j);
      if (lang === "json") {
        if (word === "true" || word === "false" || word === "null") {
          tokens.push({ kind: "kw", start: i, end: j });
        }
      } else if (KEYWORDS_C_LIKE.has(word)) {
        tokens.push({ kind: "kw", start: i, end: j });
      } else if (ch >= 65 && ch <= 90 && j - i > 1 && hasLower) {
        tokens.push({ kind: "typ", start: i, end: j });
      }
      i = j;
      continue;
    }
    i++;
  }
  return tokens;
}

const HIGHLIGHT_NAMES: readonly TokenKind[] = ["kw", "str", "cmt", "num", "typ", "tag", "add", "del"];

export interface HighlightTarget {
  readonly textNode: Text;
  readonly text: string;
  readonly offset: number;
}

function tokenRange(source: Text, offset: number, token: SyntaxToken): StaticRange {
  return new StaticRange({
    startContainer: source, startOffset: offset + token.start,
    endContainer: source, endOffset: offset + token.end,
  });
}

export interface FenceBlock extends HTMLElement {
  source: Text;
  highlight?(appended: string): void;
}

type FenceMarks = Map<TokenKind, { color: Highlight; ranges: StaticRange[] }>;

function paintLine(marks: FenceMarks, source: Text, grammar: string, offset: number, end: number) {
  const text = source.substringData(offset, end - offset);
  for (const token of tokenizeLine(text, grammar)) {
    let group = marks.get(token.kind);
    if (!group) {
      const name = "rsi-md-" + token.kind;
      let color = CSS.highlights.get(name);
      if (!color) CSS.highlights.set(name, color = new Highlight());
      marks.set(token.kind, group = {color, ranges: []});
    }
    const range = tokenRange(source, offset, token);
    group.color.add(range);
    group.ranges.push(range);
  }
}

function registerCodeBlock() {
  const visible = new IntersectionObserver(entries => {
    for (const entry of entries) {
      if (!entry.isIntersecting) continue;
      visible.unobserve(entry.target);
      (entry.target as CodeBlock).activate();
    }
  });

  class CodeBlock extends HTMLElement {
    source!: Text;
    grammar!: string;
    private marks?: FenceMarks;
    private line = 0;

    connectedCallback() { visible.observe(this); }

    disconnectedCallback() {
      visible.unobserve(this);
      this.line = 0;
      this.clearTail();
      this.marks = undefined;
    }

    activate() {
      if (!this.isConnected || this.marks) return;
      this.marks = new Map();
      this.highlight(this.source.data);
    }

    private clearTail() {
      if (!this.marks) return;
      for (const [kind, {ranges, color}] of this.marks) {
        while (ranges.length && ranges[ranges.length - 1]!.startOffset >= this.line) {
          color.delete(ranges.pop()!);
        }
        if (!color.size) CSS.highlights.delete("rsi-md-" + kind);
        if (!ranges.length) this.marks.delete(kind);
      }
    }

    highlight(appended: string) {
      if (!this.marks) return;
      // Only the unfinished line can change, including a split closing fence.
      const source = this.source;
      const base = source.length - appended.length;
      if (!appended || this.line !== base) this.clearTail();
      let from = 0;
      while (this.line < source.length) {
        const newline = appended.indexOf("\n", from);
        const end = newline < 0 ? source.length : base + newline;
        if (end - this.line <= maxLineLength) {
          paintLine(this.marks, source, this.grammar, this.line, end);
        }
        if (newline < 0) break;
        from = newline + 1;
        this.line = base + from;
      }
    }
  }

  customElements.define("rsi-code-block", CodeBlock);
}

export function createFenceBlock(doc: Document, source: Text, info: string): FenceBlock {
  const label = info.split(/\s/, 1)[0]!.toLowerCase();
  const grammar = Object.hasOwn(EXT_TO_LANG, label) && EXT_TO_LANG[label];
  if (!grammar || !globalThis.CSS?.highlights) return Object.assign(doc.createElement("div"), {source});
  if (!customElements.get("rsi-code-block")) registerCodeBlock();
  return Object.assign(doc.createElement("rsi-code-block"), { source, grammar });
}

let reviewHighlightGeneration = 0;
let reviewHighlightTimer: ReturnType<typeof setTimeout> | undefined;

export function clearReviewHighlights(): void {
  reviewHighlightGeneration++;
  if (reviewHighlightTimer !== undefined) {
    clearTimeout(reviewHighlightTimer);
    reviewHighlightTimer = undefined;
  }
  if (!CSS.highlights?.size) return;
  for (const kind of HIGHLIGHT_NAMES) CSS.highlights.delete("rsi-tok-" + kind);
}

const EAGER_REVIEW_HIGHLIGHT_LINES = 64;
const REVIEW_HIGHLIGHT_CHUNK = 320;

export function applyCssHighlights(targets: readonly HighlightTarget[], lang: string): void {
  if (!CSS.highlights || typeof Highlight !== "function" || typeof StaticRange !== "function") return;
  const generation = ++reviewHighlightGeneration;
  if (reviewHighlightTimer !== undefined) {
    clearTimeout(reviewHighlightTimer);
    reviewHighlightTimer = undefined;
  }
  const colors = new Map<TokenKind, Highlight>();
  const paintRange = (from: number, to: number) => {
    for (let i = from; i < to; i++) {
      const { textNode, text, offset } = targets[i]!;
      if (text.length > maxLineLength) continue;
      for (const token of tokenizeLine(text, lang)) {
        let color = colors.get(token.kind);
        if (!color) colors.set(token.kind, color = new Highlight());
        color.add(tokenRange(textNode, offset, token));
      }
    }
    for (const kind of HIGHLIGHT_NAMES) {
      const color = colors.get(kind);
      if (color) CSS.highlights.set("rsi-tok-" + kind, color);
      else CSS.highlights.delete("rsi-tok-" + kind);
    }
  };
  const eagerEnd = Math.min(targets.length, EAGER_REVIEW_HIGHLIGHT_LINES);
  paintRange(0, eagerEnd);
  if (eagerEnd >= targets.length) return;
  let cursor = eagerEnd;
  const step = () => {
    reviewHighlightTimer = undefined;
    if (generation !== reviewHighlightGeneration) return;
    const next = Math.min(targets.length, cursor + REVIEW_HIGHLIGHT_CHUNK);
    paintRange(cursor, next);
    cursor = next;
    if (cursor < targets.length) reviewHighlightTimer = setTimeout(step, 0);
  };
  reviewHighlightTimer = setTimeout(step, 0);
}
