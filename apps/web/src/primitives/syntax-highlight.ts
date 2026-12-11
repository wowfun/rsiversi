/** Single-pass O(n) syntax tokenizer and zero-DOM-bloat CSS Custom Highlight API helper. */

export type TokenKind = "kw" | "str" | "cmt" | "num" | "typ" | "tag";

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

const EXT_TO_LANG: Record<string, string> = {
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

const HIGHLIGHT_NAMES: readonly TokenKind[] = ["kw", "str", "cmt", "num", "typ", "tag"];

export interface HighlightTarget {
  readonly textNode: Text;
  readonly text: string;
  readonly offset: number;
}

/**
 * Registers syntax token ranges via the CSS Custom Highlight API (`::highlight(rsi-tok-*)`).
 * Adds zero DOM elements while coloring arbitrary text nodes in Chromium / WebKitGTK / Firefox.
 */
export function applyCssHighlights(
  targets: readonly HighlightTarget[],
  lang: string,
): void {
  const cssObj = (globalThis as { CSS?: { highlights?: Map<string, unknown> } }).CSS;
  const HighlightCtor = (globalThis as { Highlight?: new (...ranges: AbstractRange[]) => unknown }).Highlight;
  const StaticRangeCtor = (
    globalThis as {
      StaticRange?: new (init: {
        startContainer: Node;
        startOffset: number;
        endContainer: Node;
        endOffset: number;
      }) => AbstractRange;
    }
  ).StaticRange;
  if (!cssObj?.highlights || typeof HighlightCtor !== "function" || typeof StaticRangeCtor !== "function") {
    return;
  }
  const buckets = new Map<TokenKind, AbstractRange[]>();
  for (const kind of HIGHLIGHT_NAMES) buckets.set(kind, []);
  if (lang !== "text") {
    for (const target of targets) {
      const tokens = tokenizeLine(target.text, lang);
      const maxLen = target.textNode.data.length;
      for (const tok of tokens) {
        const startOffset = target.offset + tok.start;
        const endOffset = target.offset + tok.end;
        if (startOffset < 0 || endOffset > maxLen || startOffset >= endOffset) continue;
        buckets.get(tok.kind)!.push(
          new StaticRangeCtor({
            startContainer: target.textNode,
            startOffset,
            endContainer: target.textNode,
            endOffset,
          }),
        );
      }
    }
  }
  for (const kind of HIGHLIGHT_NAMES) {
    const key = `rsi-tok-${kind}`;
    const ranges = buckets.get(kind)!;
    if (ranges.length > 0) {
      cssObj.highlights.set(key, new HighlightCtor(...ranges));
    } else {
      cssObj.highlights.delete(key);
    }
  }
}
