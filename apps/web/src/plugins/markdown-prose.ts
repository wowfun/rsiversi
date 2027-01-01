import type { Tokens } from "marked";

const BLOCK_START = /^(?:[ \t#>+-]|[0-9]+[.)])/;
const MARKUP = /[\n\r\\`*_[\]<>&@$]|~~|:\/\/|www\./i;

/** A previously plain prefix ends at from and can split "www." or "://". */
export function isPlainSingleLineProse(source: string, from = 0): boolean {
  const tail = from > 3 ? source.slice(from - 3) : source;
  // A new delimiter can complete an ordered-list number. Only a marker
  // at the start of the whole line introduces a block.
  if (BLOCK_START.test(tail) && (from <= 3 || BLOCK_START.test(source))) return false;
  return !MARKUP.test(tail);
}

export function textToken(text: string): Tokens.Text {
  return {type:"text", raw:text, text, escaped:false};
}
