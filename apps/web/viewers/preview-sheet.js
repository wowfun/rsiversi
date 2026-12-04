import Papa from "papaparse";
import { read, utils } from "xlsx/xlsx.mjs";
import { maxDisplayChars, readOpenXml } from "./openxml-sheet.js";

const maxCells = 250_000;

function delimited(bytes, format) {
  const encoding = bytes[0] === 0xff && bytes[1] === 0xfe ? "utf-16le"
    : bytes[0] === 0xfe && bytes[1] === 0xff ? "utf-16be" : "utf-8";
  let text;
  try { text = new TextDecoder(encoding, { fatal: true }).decode(bytes); }
  catch { throw new Error("encoding"); }
  const rows = [];
  let columns = 1;
  Papa.parse(text, {
    delimiter: format === "csv" ? "," : "\t",
    step({ data, errors }) {
      if (errors.length) throw new Error("invalid");
      columns = Math.max(columns, data.length);
      if ((rows.length + 1) * columns > maxCells) throw new Error("large");
      rows.push(data);
    },
  });
  return [{ name: format.toUpperCase(), rows, height: Math.max(1, rows.length), columns }];
}

function legacyWorkbook(bytes) {
  // The general reader also accepts HTML and text. XLS inputs are OLE or BIFF.
  const ole = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1].every((v, i) => bytes[i] === v);
  if (!ole && !(bytes[0] === 9 && [0, 2, 4, 8].includes(bytes[1]))) throw new Error("invalid");
  const book = read(bytes, { type: "array", dense: true, cellHTML: false, bookVBA: false });
  let area = 0, displayChars = 0;
  const sheets = [];
  for (const [index, name] of book.SheetNames.entries()) {
    if (book.Workbook?.Sheets?.[index]?.Hidden) continue;
    const sheet = book.Sheets[name];
    const end = utils.decode_range(sheet["!ref"] ?? "A1").e;
    const height = end.r + 1, columns = end.c + 1;
    area += height * columns;
    if (!Number.isSafeInteger(area) || height < 1 || columns < 1 || area > maxCells) throw new Error("large");
    const rows = [];
    sheet["!data"]?.forEach((row, r) => {
      if (r >= height || row.length > columns) throw new Error("invalid");
      const values = [];
      row.forEach((cell, c) => {
        if (!cell || cell.t === "z") return;
        const text = cell.w ?? (cell.v == null && cell.f ? "=" + cell.f : utils.format_cell(cell));
        displayChars += text.length;
        if (displayChars > maxDisplayChars) throw new Error("large");
        values[c] = text;
      });
      rows[r] = values;
    });
    sheets.push({ name, rows, height, columns });
  }
  if (!sheets.length) throw new Error("invalid");
  return sheets;
}

self.onmessage = ({ data: { bytes, format } }) => {
  try {
    let sheets;
    switch (format) {
      case "xlsx": sheets = readOpenXml(bytes, maxCells); break;
      case "xls": sheets = legacyWorkbook(bytes); break;
      case "csv": case "tsv": sheets = delimited(bytes, format); break;
      default: throw new Error("invalid");
    }
    self.postMessage({ sheets });
  } catch (error) {
    self.postMessage({ error: ["large", "encoding"].includes(error.message) ? error.message : "invalid" });
  }
};
