import Papa from "papaparse";
import { MAX_SHEET_CELLS } from "./workbook-layout.js";
import { receiveSheet } from "./sheet-worker.js";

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
      if ((rows.length + 1) * columns > MAX_SHEET_CELLS) throw new Error("large");
      rows.push(data);
    },
  });
  return [{ name: format.toUpperCase(), rows, height: Math.max(1, rows.length), columns }];
}

self.onmessage = receiveSheet(delimited);
