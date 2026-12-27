import { Marked, type Token } from "marked";
import markedCjkFriendly from "marked-cjk-friendly";

let asciiGfm: Marked | undefined;
let gfm: Marked | undefined;
let formulas: Marked | undefined;
let fullDecodeCache: ((text: string) => string) | undefined;
let fullDecodePromise: Promise<void> | undefined;

function ensureFullEntityDecoder(): void {
  fullDecodePromise ??= import("entities/decode").then(mod => {
    fullDecodeCache = mod.decodeHTMLStrict;
  });
}

if (typeof window === "undefined") {
  ensureFullEntityDecoder();
}

const BASIC_ENTITIES: Readonly<Record<string, string>> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: "\u00A0",
  ndash: "\u2013",
  mdash: "\u2014",
  hellip: "\u2026",
  copy: "\u00A9",
  reg: "\u00AE",
  trade: "\u2122",
  times: "\u00D7",
  middot: "\u00B7",
};

function decodeNumericCodePoint(cp: number): string | null {
  if (!Number.isInteger(cp) || cp < 1 || cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) {
    return "\uFFFD";
  }
  return String.fromCodePoint(cp);
}

export function decodeHtmlEntities(text: string): string {
  if (!text.includes("&")) return text;
  if (fullDecodeCache) return fullDecodeCache(text);
  let sawExoticNamed = false;
  const replaced = text.replace(/&(?:#(\d+)|#[xX]([0-9a-fA-F]+)|([A-Za-z][A-Za-z0-9]+));/g, (full, dec, hex, named) => {
    if (dec !== undefined) return decodeNumericCodePoint(Number.parseInt(dec, 10)) ?? full;
    if (hex !== undefined) return decodeNumericCodePoint(Number.parseInt(hex, 16)) ?? full;
    const hit = BASIC_ENTITIES[named as string];
    if (hit !== undefined) return hit;
    sawExoticNamed = true;
    return full;
  });
  if (sawExoticNamed) ensureFullEntityDecoder();
  return replaced;
}

const NON_ASCII_RE = /[^\x00-\x7f]/;

export function lexMarkdown(source: string, streaming: boolean): Token[] {
  const engine =
    streaming || !source.includes("$")
      ? NON_ASCII_RE.test(source)
        ? (gfm ??= new Marked(markedCjkFriendly()))
        : (asciiGfm ??= new Marked())
      : (formulas ??= new Marked(markedCjkFriendly(), {
          extensions: [
            {
              name: "math",
              level: "inline",
              start: s => s.indexOf("$"),
              tokenizer(s) {
                if (s[0] !== "$") return;
                const match =
                  /^\$\$(?!\$)([\s\S]+?)\$\$(?!\$)|^\$(?![\s$])((?:\\.|[^\\$\n])+?)(?<!\s)\$(?![\d$])/.exec(s);
                if (match) return { type: "math", raw: match[0], text: match[1] ?? match[2], display: !!match[1] };
              },
            },
          ],
        }));
  return engine.lexer(source);
}

/** Local documents use the same GFM tree for asset resolution and visible blocks. */
export function parseMarkdownFile(source: string) {
  const front = source.startsWith("---")
    ? /^---[ \t]*\r?\n([\s\S]*?)^(?:---|\.\.\.)[ \t]*(?:\r?\n|$)/m.exec(source) : null;
  const hasFront = front && front.index === 0;
  const text = hasFront ? source.slice(front[0].length) : source;
  return {source, frontmatter:hasFront ? front[1] : undefined, tokens:lexMarkdown(text,true)};
}
