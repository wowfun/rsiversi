import type { Tokens } from "marked";

const MARKUP = /[\n\r\\`*_[\]<>&~@$]|^(?:[ \t#>+-]|[0-9]+[.)])|:\/\/|www\./i;

export function isPlainSingleLineProse(source: string): boolean {
  return !MARKUP.test(source);
}

export function textToken(text: string): Tokens.Text {
  return {type:"text", raw:text, text, escaped:false};
}
