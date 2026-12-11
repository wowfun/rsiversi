import Papa from "papaparse";
import { read, utils } from "xlsx/xlsx.mjs";
import { readOpenXml, workbookCells } from "./openxml-sheet.js";
import { readDocx, readPptx } from "./openxml-doc.js";
import { readPdf } from "./pdf-parser.js";
import { addVisibility, hiddenRuns } from "./workbook-layout.js";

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
  const book = read(bytes, { type: "array", dense: true, cellStyles: true, cellHTML: false, bookVBA: false });
  let area = 0;
  const previewCell = workbookCells();
  const sheets = [];
  for (const [index, name] of book.SheetNames.entries()) {
    if (book.Workbook?.Sheets?.[index]?.Hidden) continue;
    const sheet = book.Sheets[name];
    const end = utils.decode_range(sheet["!ref"] ?? "A1").e;
    const height = end.r + 1, columns = end.c + 1;
    area += height * columns;
    if (!Number.isSafeInteger(area) || height < 1 || columns < 1 || area > maxCells) throw new Error("large");
    const rows = [];
    const result = { name, rows, height, columns };
    const rowInfo = sheet["!rows"], colInfo = sheet["!cols"];
    for (const [key, size, info] of [["rowJumps", height, rowInfo], ["columnJumps", columns, colInfo]]) {
      if (!info) continue;
      const ranges = [];
      info.forEach((entry, i) => { if (entry?.hidden) ranges.push([i, i]); });
      addVisibility(result, key, size, hiddenRuns(ranges));
    }
    sheet["!data"]?.forEach((row, r) => {
      if (r >= height || row.length > columns) throw new Error("invalid");
      if (rowInfo?.[r]?.hidden) return;
      const values = [];
      row.forEach((cell, c) => {
        if (!cell || cell.t === "z" || colInfo?.[c]?.hidden) return;
        const text = cell.f && cell.v == null ? undefined : cell.w ?? utils.format_cell(cell);
        values[c] = previewCell(text, cell.f);
      });
      rows[r] = values;
    });
    sheets.push(result);
  }
  if (!sheets.length) throw new Error("invalid");
  return sheets;
}

self.onmessage = ({ data: { bytes, format } }) => {
  try {
    switch (format) {
      case "xlsx":
        self.postMessage({ sheets: readOpenXml(bytes, maxCells) });
        break;
      case "xls":
        self.postMessage({ sheets: legacyWorkbook(bytes) });
        break;
      case "csv":
      case "tsv":
        self.postMessage({ sheets: delimited(bytes, format) });
        break;
      case "docx":
        self.postMessage({ document: readDocx(bytes) });
        break;
      case "pptx":
        self.postMessage({ document: readPptx(bytes) });
        break;
      case "pdf":
        self.postMessage({ document: readPdf(bytes) });
        break;
      default:
        throw new Error("invalid");
    }
  } catch (error) {
    self.postMessage({ error: ["large", "encoding"].includes(error?.message) ? error.message : "invalid" });
  }
};
