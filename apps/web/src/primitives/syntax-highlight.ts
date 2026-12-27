/** Single-pass O(n) syntax tokenizer and zero-DOM-bloat CSS Custom Highlight API helper. */

export type TokenKind = "kw" | "str" | "cmt" | "num" | "typ" | "tag" | "fn" | "add" | "del";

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
  "abstract", "alias", "and", "assert", "auto", "begin", "bool", "boolean", "catch", "char",
  "defer", "double", "elif", "end", "esac", "eval", "except", "fi", "final", "float", "fun",
  "guard", "implements", "int", "internal", "local", "long", "module", "override", "operator", "print",
  "raise", "require", "rescue", "short", "signed", "string", "then", "throws", "unless", "unsigned", "val",
  "when", "until", "type", "typeof", "undefined", "unsafe", "use", "var", "void", "where", "while", "with", "yield",
]);

const sqlKeywords = new Set(["add", "all", "alter", "and", "as", "asc", "by", "case", "create", "database",
  "delete", "desc", "distinct", "drop", "else", "end", "exists", "from", "group", "having", "if", "in",
  "index", "inner", "insert", "into", "is", "join", "left", "like", "limit", "not", "null", "on", "or",
  "order", "outer", "right", "select", "set", "table", "then", "union", "update", "values", "when", "where"]);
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
  java: "java", kt: "kotlin", cs: "csharp",
  json: "json", jsonc: "json",
  toml: "toml", yaml: "yaml", yml: "yaml",
  css: "css", scss: "css",
  html: "html", htm: "html", xml: "html", svg: "html",
  sh: "sh", bash: "sh", zsh: "sh",
  sql: "sql",
  md: "md", markdown: "md", mdx: "md", vue: "html", svelte: "html", xhtml: "html",
  swift: "swift", dart: "dart", scala: "scala", groovy: "groovy", gradle: "groovy",
  kotlin: "kotlin", kts: "kotlin", m: "objc", mm: "objc", csharp: "csharp", fs: "fsharp",
  cxx: "c", hxx: "c", cu: "cuda", zig: "zig", d: "d", php: "php", rb: "ruby", ruby: "ruby",
  r: "r", pl: "perl", perl: "perl", jl: "julia", lua: "lua", hs: "haskell", ex: "elixir", exs: "elixir",
  tsql: "sql", psql: "sql", mysql: "sql", less: "css", sass: "css", styl: "css", wasm: "wat", wat: "wat",
  ini: "ini", cfg: "ini", properties: "ini", env: "sh", fish: "sh", ps1: "powershell", psm1: "powershell",
  dockerfile: "docker", makefile: "make", cmake: "cmake", tf: "hcl", hcl: "hcl", graphql: "graphql",
  gql: "graphql", proto: "proto", tex: "latex", latex: "latex", clj: "clojure", lisp: "lisp", vim: "vim",
};

export function languageFromPath(filePath?: string | null): string {
  if (!filePath) return "text";
  const ext = /\.([a-z0-9]+)$/i.exec(filePath)?.[1]?.toLowerCase();
  if (ext) return EXT_TO_LANG[ext] ?? "text";
  if (/(?:^|[/\\])Dockerfile$/i.test(filePath)) return "docker";
  if (/(?:^|[/\\])Makefile$/i.test(filePath)) return "make";
  return "text";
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

const hashLanguages = new Set(["python","sh","ruby","toml","yaml","perl","julia","r","make","cmake","ini",
  "graphql","powershell","hcl","docker","elixir"]);
const dashLanguages = new Set(["sql","lua","haskell"]);
const semicolonLanguages = new Set(["ini","lisp","clojure","wat"]);

/** Closing delimiter of a multiline comment or string crossing a line or chunk boundary. */
export interface ChunkCarryState { end?: string; }

export function tokenizeLine(line: string, lang: string, carry?: ChunkCarryState): SyntaxToken[] {
  if (!line || lang === "text") return [];
  const tokens: SyntaxToken[] = [];
  const len = line.length;
  if (lang === "diff") {
    const kind = line.startsWith("@@") || line.startsWith("diff ") ? "kw"
      : line.startsWith("+") ? "add" : line.startsWith("-") ? "del" : undefined;
    return kind ? [{kind, start:0, end:len}] : [];
  }
  const hashComment = hashLanguages.has(lang);
  const slashComment = !hashComment && !dashLanguages.has(lang) && !semicolonLanguages.has(lang) &&
    lang !== "html" && lang !== "md" && lang !== "latex";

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

  function block(start: number, from: number, delimiter: string) {
    const close = line.indexOf(delimiter, from);
    const end = close < 0 ? len : close + delimiter.length;
    const string = delimiter[0] === '"' || delimiter[0] === "'" || delimiter[0] === "`";
    tokens.push({kind:string ? "str" : "cmt", start, end});
    if (carry) carry.end = close < 0 ? delimiter : undefined;
    return end;
  }

  let i = carry?.end ? block(0, 0, carry.end) : 0;
  while (i < len) {
    const ch = line.charCodeAt(i);
    // Line comments
    if (slashComment && ch === 47 && line.charCodeAt(i + 1) === 47) {
      tokens.push({ kind: "cmt", start: i, end: len });
      break;
    }
    if ((slashComment || lang === "sql" || lang === "hcl") && ch === 47 && line.charCodeAt(i + 1) === 42) {
      i = block(i, i + 2, "*/");
      continue;
    }
    if ((hashComment && ch === 35) || (dashLanguages.has(lang) && line.startsWith("--", i)) ||
        (semicolonLanguages.has(lang) && ch === 59) || (lang === "latex" && ch === 37)) {
      tokens.push({ kind: "cmt", start: i, end: len });
      break;
    }
    if (ch === 60 && lang === "html" && line.startsWith("<!--", i)) {
      i = block(i, i + 4, "-->");
      continue;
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
      if ((lang === "python" || lang === "julia" || lang === "kotlin") &&
          line.charCodeAt(i+1) === ch && line.charCodeAt(i+2) === ch) {
        i = block(i, i+3, line.slice(i,i+3));
        continue;
      }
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
      if (carry && quote === 96 && j >= len && (j === i+1 || line.charCodeAt(j-1) !== quote)) carry.end = "`";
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
      } else if (lang === "sql" ? sqlKeywords.has(word.toLowerCase()) : KEYWORDS_C_LIKE.has(word)) {
        tokens.push({ kind: "kw", start: i, end: j });
      } else if (line.charCodeAt(j) === 40) {
        tokens.push({ kind: "fn", start: i, end: j });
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

export interface HighlightTarget {
  readonly textNode: Text;
  readonly text: string;
  readonly offset: number;
  readonly side?: "old" | "new";
  readonly compare?: string;
}

function tokenRange(source: Text, offset: number, token: Pick<SyntaxToken, "start" | "end">): StaticRange {
  return new StaticRange({
    startContainer: source, startOffset: offset + token.start,
    endContainer: source, endOffset: offset + token.end,
  });
}

export interface FenceBlock extends HTMLElement {
  source: Text;
  highlight?(appended: string): void;
}

type Marks = Map<string, { color: Highlight; ranges: StaticRange[] }>;

function mark(marks: Marks, name: string, range: StaticRange) {
  let group = marks.get(name);
  if (!group) {
    let color = CSS.highlights.get(name);
    if (!color) CSS.highlights.set(name, color = new Highlight());
    marks.set(name, group = {color, ranges:[]});
  }
  group.color.add(range);
  group.ranges.push(range);
}

function paintLine(marks: Marks, source: Text, grammar: string, offset: number, end: number, carry: ChunkCarryState) {
  const text = source.substringData(offset, end - offset);
  for (const token of tokenizeLine(text, grammar, carry)) {
    mark(marks, "rsi-md-" + token.kind, tokenRange(source, offset, token));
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
    private marks?: Marks;
    private line = 0;
    private readonly carry: ChunkCarryState = {};

    connectedCallback() { visible.observe(this); }

    disconnectedCallback() {
      visible.unobserve(this);
      this.line = 0;
      this.carry.end = undefined;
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
        if (!color.size) CSS.highlights.delete(kind);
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
          paintLine(this.marks, source, this.grammar, this.line, end, newline < 0 ? {...this.carry} : this.carry);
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

/** Read-only code from recorded tool arguments and results. */
export function recordedCode(doc: Document, text: string, language: string) {
  const source = doc.createTextNode(text);
  const block = createFenceBlock(doc, source, language);
  const pre = doc.createElement("pre");
  pre.tabIndex = 0;
  pre.append(source);
  block.append(pre);
  return block;
}

/** Exclude a replacement's common prefix and suffix without splitting UTF-16 surrogate pairs. */
export function innerChange(text: string, other: string) {
  let start = 0;
  const shortest = Math.min(text.length,other.length);
  while (start < shortest && text[start] === other[start]) start++;
  if (start && /[\ud800-\udbff]/.test(text[start - 1]!)) start--;
  let tail = 0;
  while (tail < shortest - start && text[text.length - 1 - tail] === other[other.length - 1 - tail]) tail++;
  if (tail && /[\udc00-\udfff]/.test(text[text.length - tail]!)) tail--;
  const end = text.length - tail;
  return start < end ? {start,end} : undefined;
}

/** Highlights share their styles across panes. Each pane removes only its own ranges. */
export function createCodeHighlights() {
  const marks: Marks = new Map();
  const enabled = globalThis.CSS?.highlights && typeof Highlight === "function" && typeof StaticRange === "function";
  function paint(source: Text, text: string, offset: number, lang: string, carry: ChunkCarryState) {
    if (!enabled || text.length > maxLineLength) return 0;
    const tokens = tokenizeLine(text, lang, carry);
    for (const token of tokens) mark(marks,"rsi-tok-" + token.kind,tokenRange(source,offset,token));
    return tokens.length;
  }
  function compare(source: Text, text: string, offset: number, other: string, side: "old" | "new") {
    if (!enabled) return;
    const range = innerChange(text,other);
    if (range) mark(marks,"rsi-diff-" + side,tokenRange(source,offset,range));
  }
  function clear() {
    for (const [name,{color,ranges}] of marks) {
      for (const range of ranges) color.delete(range);
      if (!color.size) CSS.highlights.delete(name);
    }
    marks.clear();
  }
  function scan(text:string, lang:string, carry:ChunkCarryState) {
    for (let from = 0; from < text.length;) {
      const newline = text.indexOf("\n",from);
      const end = newline < 0 ? text.length : newline;
      if (end - from <= maxLineLength) tokenizeLine(text.slice(from,end),lang,carry);
      from = end+1;
    }
  }
  return {paint,compare,clear,scan};
}

export function applyCssHighlights(targets: readonly HighlightTarget[], lang: string) {
  const highlights = createCodeHighlights();
  const carry = {old:{} as ChunkCarryState, new:{} as ChunkCarryState};
  let timer: ReturnType<typeof setTimeout> | undefined;
  let i = 0;
  function paint() {
    const end = Math.min(targets.length, i === 0 ? 64 : i + 320);
    for (; i < end; i++) {
      const {textNode,text,offset,compare,side = "new"} = targets[i]!;
      highlights.paint(textNode,text,offset,lang,carry[side]);
      if (compare !== undefined) highlights.compare(textNode,text,offset,compare,side);
    }
    if (i < targets.length) timer = setTimeout(paint, 0);
  }
  paint();
  return () => { clearTimeout(timer); highlights.clear(); };
}
