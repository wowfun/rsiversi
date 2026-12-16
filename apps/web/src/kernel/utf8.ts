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
