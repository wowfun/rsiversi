/** Zero-dependency RFC-4180 CSV/TSV parser for the local preview iframe. */

export function readDelimited(bytes, format, maxCells) {
  const encoding = bytes[0] === 0xff && bytes[1] === 0xfe ? "utf-16le"
    : bytes[0] === 0xfe && bytes[1] === 0xff ? "utf-16be" : "utf-8";
  let text;
  try { text = new TextDecoder(encoding, { fatal: true }).decode(bytes); }
  catch { throw new Error("encoding"); }

  if (text.length === 0) {
    return [{ name: format.toUpperCase(), rows: [[""]], height: 1, columns: 1 }];
  }

  const sep = format === "csv" ? 44 : 9; // ',' or '\t'
  const len = text.length;
  const rows = [];
  let columns = 1;
  let row = [];
  let i = 0;

  // Strip a leading UTF-8/UTF-16 BOM if the decoder preserved it (TextDecoder strips by default, guard anyway).
  if (text.charCodeAt(0) === 0xfeff) i = 1;

  while (true) {
    let field;
    if (i < len && text.charCodeAt(i) === 34) { // '"'
      i++;
      let start = i;
      let chunks = null;
      let closed = false;
      while (i < len) {
        if (text.charCodeAt(i) === 34) {
          if (i + 1 < len && text.charCodeAt(i + 1) === 34) {
            if (!chunks) chunks = [];
            chunks.push(text.slice(start, i + 1));
            i += 2;
            start = i;
          } else {
            field = chunks ? chunks.join("") + text.slice(start, i) : text.slice(start, i);
            i++;
            closed = true;
            break;
          }
        } else {
          i++;
        }
      }
      if (!closed) throw new Error("invalid");
      // After a closing quote, expect delimiter, CR, LF, or EOF.
      if (i < len) {
        const next = text.charCodeAt(i);
        if (next !== sep && next !== 10 && next !== 13) throw new Error("invalid");
      }
    } else {
      const start = i;
      while (i < len) {
        const c = text.charCodeAt(i);
        if (c === sep || c === 10 || c === 13) break;
        i++;
      }
      field = text.slice(start, i);
    }

    row.push(field);

    if (i < len && text.charCodeAt(i) === sep) {
      i++;
      continue;
    }

    // End of row (CR, CRLF, LF, or EOF)
    if (row.length > columns) columns = row.length;
    if ((rows.length + 1) * columns > maxCells) throw new Error("large");
    rows.push(row);

    if (i >= len) break;
    if (text.charCodeAt(i) === 13) {
      i++;
      if (i < len && text.charCodeAt(i) === 10) i++;
    } else if (text.charCodeAt(i) === 10) {
      i++;
    }
    row = [];
  }

  return [{ name: format.toUpperCase(), rows, height: Math.max(1, rows.length), columns }];
}
