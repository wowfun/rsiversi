import { unzipSync } from "fflate";
import { SaxesParser } from "saxes";
import { SSF, utils } from "xlsx/xlsx.mjs";
import { addVisibility, hiddenRuns, isHidden } from "./workbook-layout.js";

const maxMarkup = 64 * 1024 * 1024;
const maxDisplayChars = 32 * 1024 * 1024;
const spreadsheetNamespace = /^https?:\/\/(?:schemas\.openxmlformats\.org\/spreadsheetml\/2006\/main|purl\.oclc\.org\/ooxml\/spreadsheetml\/main)$/;

export function workbookCells() {
  let chars = 0;
  return (text, expression) => {
    const formula = expression ? "=" + expression : "";
    chars += (text?.length ?? 0) + formula.length;
    if (chars > maxDisplayChars) throw new Error("large");
    if (text === undefined) return formula;
    return formula ? {text, formula} : text;
  };
}

function archive(bytes) {
  const names = new Set();
  let expanded = 0;
  const entries = unzipSync(bytes, { filter({name, size, originalSize, compression}) {
    if (!/\.(?:xml|rels)$/i.test(name)) return false;
    const key = name.toLowerCase();
    if (names.has(key) || (!compression && originalSize !== size)) throw new Error("invalid");
    names.add(key);
    expanded += originalSize;
    if (expanded > maxMarkup || names.size > 4096) throw new Error("large");
    return true;
  } });
  if (!names.has("[content_types].xml")) throw new Error("invalid");
  return new Map(Object.entries(entries).map(([name, data]) => [name.toLowerCase(), data]));
}

function xml(parts, path, open, close, text) {
  const bytes = parts.get(path.toLowerCase());
  if (!bytes) throw new Error("invalid");
  const le = bytes[0] === 0xff && bytes[1] === 0xfe || bytes[0] === 60 && bytes[1] === 0;
  const be = bytes[0] === 0xfe && bytes[1] === 0xff || bytes[0] === 0 && bytes[1] === 60;
  const parser = new SaxesParser({ xmlns:true });
  parser.on("opentag", open);
  if (close) parser.on("closetag", close);
  if (text) { parser.on("text", text); parser.on("cdata", text); }
  parser.write(new TextDecoder(le ? "utf-16le" : be ? "utf-16be" : "utf-8", {fatal:true}).decode(bytes)).close();
}

function relationships(parts, owner) {
  const slash = owner.lastIndexOf("/") + 1, directory = owner.slice(0, slash);
  const result = new Map();
  xml(parts, directory + "_rels/" + owner.slice(slash) + ".rels", tag => {
    if (tag.local !== "Relationship") return;
    const { Id, Target, TargetMode, Type } = tag.attributes;
    if (TargetMode?.value === "External") return;
    const path = Target.value.startsWith("/") ? [] : directory.split("/").filter(Boolean);
    for (const segment of Target.value.split("/")) {
      if (segment === "." || !segment) continue;
      if (segment === "..") {
        if (!path.length) throw new Error("invalid");
        path.pop();
      } else path.push(segment);
    }
    if (result.has(Id.value)) throw new Error("invalid");
    result.set(Id.value, {kind:Type.value.split("/").pop(), path:path.join("/")});
  });
  return result;
}

function strings(parts, path) {
  const result = [];
  let value = "", phonetic = false, capture = false;
  xml(parts, path, tag => {
    if (tag.local === "si") value = "";
    if (tag.local === "rPh") phonetic = true;
    if (tag.local === "t") capture = !phonetic;
  }, tag => {
    if (tag.local === "si") result.push(unescapeText(value));
    if (tag.local === "rPh") phonetic = false;
    if (tag.local === "t") capture = false;
  }, chunk => { if (capture) value += chunk; });
  return result;
}

function unescapeText(text) {
  return text.replace(/_x([0-9a-f]{4})_/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
}

function numberFormats(parts, path) {
  const custom = new Map(), formats = [];
  let cellFormats = false;
  xml(parts, path, tag => {
    const attrs = tag.attributes;
    if (tag.local === "numFmt") custom.set(Number(attrs.numFmtId.value), attrs.formatCode.value);
    if (tag.local === "cellXfs") cellFormats = true;
    if (cellFormats && tag.local === "xf") formats.push(Number(attrs.numFmtId?.value ?? 0));
  }, tag => { if (tag.local === "cellXfs") cellFormats = false; });
  return formats.map(id => custom.get(id) ?? id);
}

function cellText(cell, shared, formats, date1904) {
  const {type} = cell;
  const value = cell.value ?? "";
  if (cell.formula && (cell.value === undefined || value === "" && type !== "str")) return undefined;
  if (type === "s") {
    const text = shared[Number(value)];
    if (text === undefined) throw new Error("invalid");
    return text;
  }
  if (type === "b") return value === "1" || value === "true" ? "TRUE" : "FALSE";
  if (type === "inlineStr" || type === "str") return unescapeText(value);
  if (type === "e" || value === "") return value;
  const format = formats[cell.style] ?? 0;
  if (type === "d") return format ? SSF.format(format, new Date(value), {date1904}) : value;
  const numeric = Number(value);
  return Number.isFinite(numeric) ? SSF.format(format, numeric, {date1904}) : value;
}

export function readOpenXml(bytes, maxCells) {
  const parts = archive(bytes);
  const book = [...relationships(parts, "").values()].find(rel => rel.kind === "officeDocument");
  if (!book) throw new Error("invalid");
  const rels = relationships(parts, book.path);
  let formats = [], shared = [], date1904 = false;
  for (const {kind, path} of rels.values()) {
    if (kind === "styles") formats = numberFormats(parts, path);
    if (kind === "sharedStrings") shared = strings(parts, path);
  }
  const sheets = [];
  let area = 0;
  const previewCell = workbookCells();
  xml(parts, book.path, tag => {
    if (!spreadsheetNamespace.test(tag.uri)) return;
    const attrs = tag.attributes;
    if (tag.local === "workbookPr") date1904 = ["true", "1"].includes(attrs.date1904?.value);
    if (tag.local !== "sheet" || ["hidden", "veryHidden"].includes(attrs.state?.value)) return;
    const id = Object.values(attrs).find(attr => attr.local === "id" && attr.uri.endsWith("/relationships"))?.value;
    const rel = rels.get(id);
    if (!rel) throw new Error("invalid");
    if (rel.kind !== "worksheet") return;
    const sheet = {name:attrs.name.value, height:1, columns:1, rows:[]};
    const hiddenRows = [], columnRanges = [];
    let columnsHidden, rowHidden = false;
    let row = -1, column = -1, cell, field, inData = false, phonetic = false;
    function include(r, c) {
      sheet.height = Math.max(sheet.height, r + 1);
      sheet.columns = Math.max(sheet.columns, c + 1);
      if (!Number.isSafeInteger(r) || !Number.isSafeInteger(c) || r < 0 || c < 0 ||
          area + sheet.height * sheet.columns > maxCells) throw new Error("large");
    }
    xml(parts, rel.path, el => {
      if (!spreadsheetNamespace.test(el.uri)) return;
      const attr = el.attributes;
      if (el.local === "col" && ["1","true"].includes(attr.hidden?.value)) {
        const start = Number(attr.min?.value), end = Number(attr.max?.value);
        if (!(Number.isSafeInteger(start) && Number.isSafeInteger(end) && start > 0 && end >= start)) throw new Error("invalid");
        columnRanges.push([start - 1, end - 1]);
      }
      if (el.local === "sheetData") {
        inData = true;
        if (columnRanges.length) columnsHidden = hiddenRuns(columnRanges);
      }
      if (el.local === "mergeCell") {
        const {e} = utils.decode_range(attr.ref.value);
        include(e.r, e.c);
      }
      if (!inData) return;
      switch (el.local) {
        case "row":
          row = attr.r ? Number(attr.r.value) - 1 : row + 1;
          column = -1;
          include(row, 0);
          rowHidden = ["1","true"].includes(attr.hidden?.value);
          if (rowHidden) hiddenRows.push([row, row]);
          break;
        case "c": {
          const pos = attr.r ? utils.decode_cell(attr.r.value) : {r:row, c:column + 1};
          include(pos.r, pos.c);
          column = pos.c;
          if (!rowHidden && !(columnsHidden && isHidden(columnsHidden, column))) {
            cell = {row:pos.r, type:attr.t?.value ?? "n", style:Number(attr.s?.value ?? 0), formula:""};
          }
          break;
        }
        case "rPh": phonetic = true; break;
        case "f": field = "formula"; break;
        case "v": if (cell) { cell.value ??= ""; field = "value"; } break;
        case "t": if (!phonetic && cell?.type === "inlineStr") { cell.value ??= ""; field = "value"; } break;
      }
    }, el => {
      if (!spreadsheetNamespace.test(el.uri)) return;
      switch (el.local) {
        case "t": case "v": case "f": field = undefined; break;
        case "rPh": phonetic = false; break;
        case "sheetData": inData = false; break;
        case "c":
          if (cell) {
            const value = previewCell(cellText(cell, shared, formats, date1904), cell.formula);
            if (value) (sheet.rows[cell.row] ??= [])[column] = value;
            cell = undefined;
          }
      }
    }, chunk => { if (cell && field) cell[field] += chunk; });
    area += sheet.height * sheet.columns;
    if (area > maxCells) throw new Error("large");
    if (hiddenRows.length) addVisibility(sheet, "rowJumps", sheet.height, hiddenRuns(hiddenRows));
    if (columnsHidden) addVisibility(sheet, "columnJumps", sheet.columns, columnsHidden);
    sheets.push(sheet);
  });
  if (!sheets.length) throw new Error("invalid");
  return sheets;
}
