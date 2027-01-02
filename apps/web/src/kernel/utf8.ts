function utf8Width(point: number): number {
  if (point < 0x80) return 1;
  if (point < 0x800) return 2;
  return point < 0x10000 ? 3 : 4;
}

/** Return the UTF-8 size if it fits, or a value above the limit otherwise. */
export function utf8Bytes(text: string, limit: number): number {
  if (text.length > limit) return text.length;
  let bytes = 0;
  for (let i = 0; i < text.length && bytes <= limit;) {
    const width = utf8Width(text.codePointAt(i)!);
    bytes += width;
    i += width === 4 ? 2 : 1;
  }
  return bytes;
}

export function utf8Prefix(text: string, maxBytes: number): string {
  if (text.length * 3 <= maxBytes) return text;
  let end = 0;
  while (end < text.length) {
    const width = utf8Width(text.codePointAt(end)!);
    if (width > maxBytes) break;
    maxBytes -= width;
    end += width === 4 ? 2 : 1;
  }
  return text.slice(0, end);
}

export type LineBreak = "\n" | "\r\n" | "\r";

export function decodeEditableUtf8(bytes:Uint8Array) {
  const bom = bytes[0] === 0xef && bytes[1] === 0xbb && bytes[2] === 0xbf;
  const text = new TextDecoder("utf-8", {fatal:true}).decode(bytes);
  if (text.includes("\0")) throw new TypeError("Binary file");
  const lines:string[] = [];
  const breaks:LineBreak[] = [];
  let from = 0, count = 0;
  for (const match of text.matchAll(/\r\n?|\n/g)) {
    if (breaks.length >= 4 * 1024 * 1024) throw new RangeError("error.editTooLarge");
    const eol = match[0] as LineBreak;
    lines.push(text.slice(from, match.index));
    breaks.push(eol);
    count += eol === "\r\n" ? 1 : eol === "\n" ? -1 : 0;
    from = match.index + eol.length;
  }
  lines.push(text.slice(from));
  const defaultEol: LineBreak = count > 0 ? "\r\n" : "\n";
  return {bom, defaultEol, lines, breaks};
}
