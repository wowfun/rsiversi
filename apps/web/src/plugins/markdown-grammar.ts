import { getDefaults, Lexer, Marked, walkTokens, type Token, type TokenizerExtension } from "marked";
import markedCjkFriendly from "marked-cjk-friendly";
import { isPlainSingleLineProse, textToken } from "./markdown-prose.ts";
export { decodeHTMLStrict as decodeHtmlEntities } from "entities/decode";

const NON_ASCII_RE = /[^\x00-\x7f]/;

const math: TokenizerExtension = {
  name: "math",
  level: "inline",
  start: s => s.indexOf("$"),
  tokenizer(s) {
    if (s[0] !== "$") return;
    const match =
      /^\$\$(?!\$)([\s\S]+?)\$\$(?!\$)|^\$(?![\s$])((?:\\.|[^\\$\n])+?)(?<!\s)\$(?![\d$])/.exec(s);
    if (match) return { type: "math", raw: match[0], text: match[1] ?? match[2], display: !!match[1] };
  },
};

const footnote: TokenizerExtension = {
  name: "footnote",
  level: "block",
  tokenizer(source) {
    const match = /^ {0,3}\[\^([^\]\s]+)\]:[ \t]*([^\n]*(?:\n(?: {4}|\t)[^\n]*)*)(?:\n|$)/.exec(source);
    if (!match) return;
    const body = match[2]!.replace(/\n(?: {4}|\t)/g, "\n");
    return {type:"footnote", raw:match[0], id:match[1]!.toUpperCase(), tokens:this.lexer.blockTokens(body, [])};
  },
};

const footnoteReference: TokenizerExtension = {
  name: "footnote-reference",
  level: "inline",
  start: s => s.indexOf("[^"),
  tokenizer(source) {
    const match = /^\[\^([^\]\s]+)\]/.exec(source);
    if (match) return {type:"footnote-reference", raw:match[0], id:match[1]!.toUpperCase()};
  },
};

class MarkdownLexer extends Lexer {
  override inlineTokens(source: string, tokens: Token[] = []): Token[] {
    if (source && !tokens.length && !this.state.inLink && !this.state.inRawBlock && isPlainSingleLineProse(source)) {
      tokens.push(textToken(source));
      return tokens;
    }
    return super.inlineTokens(source, tokens);
  }
}

export function lexMarkdown(source: string, streaming: boolean): Token[] {
  // Marked stores the tokenizer, lexer and last token tree on the options.
  const notes = !streaming && source.includes("[^");
  const formulas = !streaming && (notes || source.includes("$"));
  if (!formulas && !NON_ASCII_RE.test(source)) return new MarkdownLexer(getDefaults()).lex(source);
  const engine = new Marked(markedCjkFriendly());
  if (formulas) engine.use({extensions:notes ? [math, footnote, footnoteReference] : [math]});
  return new MarkdownLexer(engine.defaults).lex(source);
}

/** Local documents use the same GFM tree for asset resolution and visible blocks. */
export function parseMarkdownFile(source: string) {
  const front = source.startsWith("---")
    ? /^---[ \t]*\r?\n([\s\S]*?)^(?:---|\.\.\.)[ \t]*(?:\r?\n|$)/m.exec(source) : null;
  const hasFront = front && front.index === 0;
  const text = hasFront ? source.slice(front[0].length) : source;
  return {source, frontmatter:hasFront ? front[1] : undefined, tokens:lexMarkdown(text,true)};
}

export function markdownImages(tokens: Token[]) {
  const images: [string, "image"][] = [];
  walkTokens(tokens, token => {
    if (token.type === "image") images.push([token.href, "image"]);
  });
  return images;
}
