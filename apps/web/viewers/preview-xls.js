import { read, utils } from "xlsx/xlsx.mjs";
import { addVisibility, applyLayout, hiddenRuns, MAX_SHEET_CELLS, workbookCells } from "./workbook-layout.js";
import { receiveSheet } from "./sheet-worker.js";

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
    if (!Number.isSafeInteger(area) || height < 1 || columns < 1 || area > MAX_SHEET_CELLS) throw new Error("large");
    const rows = [];
    const result = { name, rows, height, columns };
    const rowInfo = sheet["!rows"], colInfo = sheet["!cols"];
    for (const [key, size, info] of [["rowJumps", height, rowInfo], ["columnJumps", columns, colInfo]]) {
      if (!info) continue;
      const ranges = [];
      info.forEach((entry, i) => { if (entry?.hidden) ranges.push([i, i]); });
      addVisibility(result, key, size, hiddenRuns(ranges));
    }
    const widths = [];
    colInfo?.forEach((column,i) => {
      if (column?.wpx > 0 && !column.hidden) widths.push([i,i,column.wpx]);
    });
    applyLayout(result,widths,sheet["!merges"] ?? []);
    sheet["!data"]?.forEach((row, r) => {
      if (r >= height || row.length > columns) throw new Error("invalid");
      if (rowInfo?.[r]?.hidden) return;
      const values = [];
      row.forEach((cell, c) => {
        if (!cell || cell.t === "z" || colInfo?.[c]?.hidden) return;
        const text = cell.f && cell.v == null ? undefined : cell.w ?? utils.format_cell(cell);
        values[c] = previewCell(result, text, cell.f);
      });
      rows[r] = values;
    });
    sheets.push(result);
  }
  if (!sheets.length) throw new Error("invalid");
  return sheets;
}

self.onmessage = receiveSheet(legacyWorkbook);
