import { unzipSync } from "fflate";
import { SaxesParser } from "saxes";
import { SSF, utils } from "xlsx/xlsx.mjs";
import { addVisibility, applyLayout, hiddenRuns, isHidden, workbookCells } from "./workbook-layout.js";

const maxMarkup = 64 * 1024 * 1024;
const spreadsheetNamespace = /^https?:\/\/(?:schemas\.openxmlformats\.org\/spreadsheetml\/2006\/main|purl\.oclc\.org\/ooxml\/spreadsheetml\/main)$/;
const utf8FatalDecoder = new TextDecoder("utf-8", { fatal: true });
let utf16LeFatalDecoder;
let utf16BeFatalDecoder;

let parsedRefRow = 0;
let parsedRefCol = 0;

function decodeCellRefInto(ref) {
  let col = 0;
  let idx = 0;
  const len = ref.length;
  while (idx < len) {
    const code = ref.charCodeAt(idx);
    if (code >= 65 && code <= 90) {
      col = col * 26 + (code - 64);
      idx++;
    } else if (code >= 97 && code <= 122) {
      col = col * 26 + (code - 96);
      idx++;
    } else {
      break;
    }
  }
  if (col === 0 || idx >= len) {
    const fallback = utils.decode_cell(ref.toUpperCase());
    parsedRefRow = fallback.r;
    parsedRefCol = fallback.c;
    return;
  }
  let row = 0;
  while (idx < len) {
    const code = ref.charCodeAt(idx);
    if (code < 48 || code > 57) {
      const fallback = utils.decode_cell(ref.toUpperCase());
      parsedRefRow = fallback.r;
      parsedRefCol = fallback.c;
      return;
    }
    row = row * 10 + (code - 48);
    idx++;
  }
  parsedRefRow = row - 1;
  parsedRefCol = col - 1;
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
  const parts = new Map();
  for (const name in entries) parts.set(name.toLowerCase(), entries[name]);
  return parts;
}

function decodeXmlBytes(bytes) {
  const le = bytes[0] === 0xff && bytes[1] === 0xfe || bytes[0] === 60 && bytes[1] === 0;
  if (le) return (utf16LeFatalDecoder ??= new TextDecoder("utf-16le", { fatal: true })).decode(bytes);
  const be = bytes[0] === 0xfe && bytes[1] === 0xff || bytes[0] === 0 && bytes[1] === 60;
  if (be) return (utf16BeFatalDecoder ??= new TextDecoder("utf-16be", { fatal: true })).decode(bytes);
  return utf8FatalDecoder.decode(bytes);
}

function xml(parts, path, open, close, text) {
  const bytes = parts.get(path.toLowerCase());
  if (!bytes) throw new Error("invalid");
  const parser = new SaxesParser({ xmlns:true });
  parser.on("opentag", open);
  if (close) parser.on("closetag", close);
  if (text) { parser.on("text", text); parser.on("cdata", text); }
  parser.write(decodeXmlBytes(bytes)).close();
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
    if (!spreadsheetNamespace.test(tag.uri)) return;
    const {local} = tag;
    if (local === "si") value = "";
    else if (local === "rPh") phonetic = true;
    else if (local === "t") capture = !phonetic;
  }, tag => {
    if (!spreadsheetNamespace.test(tag.uri)) return;
    const {local} = tag;
    if (local === "si") result.push(unescapeText(value));
    else if (local === "rPh") phonetic = false;
    else if (local === "t") capture = false;
  }, chunk => { if (capture) value += chunk; });
  return result;
}

function unescapeText(text) {
  if (text.indexOf("_x") < 0 && text.indexOf("_X") < 0) return text;
  return text.replace(/_x([0-9a-f]{4})_/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
}

function readStyles(parts, path) {
  const custom = new Map();
  const fonts = [];
  const fills = [];
  const xfs = [];
  let section = "";
  let curFont = null;
  let curFill = null;
  let curXf = null;
  xml(
    parts,
    path,
    tag => {
      if (!spreadsheetNamespace.test(tag.uri)) return;
      const {local} = tag;
      const attrs = tag.attributes;
      if (local === "numFmt") {
        custom.set(Number(attrs.numFmtId?.value), attrs.formatCode?.value);
      } else if (local === "fonts") {
        section = "fonts";
      } else if (local === "fills") {
        section = "fills";
      } else if (local === "cellXfs") {
        section = "cellXfs";
      } else if (section === "fonts" && local === "font") {
        curFont = { bold: false, italic: false };
      } else if (curFont && local === "b" && attrs.val?.value !== "0" && attrs.val?.value !== "false") {
        curFont.bold = true;
      } else if (curFont && local === "i" && attrs.val?.value !== "0" && attrs.val?.value !== "false") {
        curFont.italic = true;
      } else if (section === "fills" && local === "fill") {
        curFill = { pattern: "", color: "" };
      } else if (curFill && local === "patternFill") {
        curFill.pattern = attrs.patternType?.value ?? "";
      } else if (curFill && local === "fgColor") {
        const rgb = attrs.rgb?.value ?? "";
        if (/^[0-9a-f]{8}$/i.test(rgb)) curFill.color = "#" + rgb.slice(2);
        else if (/^[0-9a-f]{6}$/i.test(rgb)) curFill.color = "#" + rgb;
      } else if (section === "cellXfs" && local === "xf") {
        curXf = {
          numFmtId: Number(attrs.numFmtId?.value ?? 0),
          fontId: Number(attrs.fontId?.value ?? -1),
          fillId: Number(attrs.fillId?.value ?? -1),
          align: "",
        };
      } else if (curXf && local === "alignment") {
        curXf.align = attrs.horizontal?.value ?? "";
      }
    },
    tag => {
      if (!spreadsheetNamespace.test(tag.uri)) return;
      const {local} = tag;
      if (local === "fonts" || local === "fills" || local === "cellXfs") section = "";
      else if (section === "fonts" && local === "font" && curFont) {
        fonts.push(curFont);
        curFont = null;
      } else if (section === "fills" && local === "fill" && curFill) {
        fills.push(curFill.pattern === "solid" && curFill.color ? curFill.color : "");
        curFill = null;
      } else if (section === "cellXfs" && local === "xf" && curXf) {
        xfs.push(curXf);
        curXf = null;
      }
    },
  );
  const formats = xfs.map(xf => custom.get(xf.numFmtId) ?? xf.numFmtId);
  const cellStyles = xfs.map(xf => {
    const font = xf.fontId >= 0 ? fonts[xf.fontId] : null;
    const bg = xf.fillId >= 0 ? fills[xf.fillId] : "";
    const out = {};
    if (font?.bold) out.b = 1;
    if (font?.italic) out.i = 1;
    if (xf.align === "right" || xf.align === "center" || xf.align === "left") out.a = xf.align;
    if (bg) out.bg = bg;
    return Object.keys(out).length ? out : null;
  });
  return { formats, cellStyles };
}

function cellText(type, rawValue, hasValue, styleIdx, formula, shared, formats, date1904) {
  const value = rawValue ?? "";
  if (formula && (!hasValue || (value === "" && type !== "str"))) return undefined;
  if (type === "s") {
    const text = shared[Number(value)];
    if (text === undefined) throw new Error("invalid");
    return text;
  }
  if (type === "b") return value === "1" || value === "true" ? "TRUE" : "FALSE";
  if (type === "inlineStr" || type === "str") return unescapeText(value);
  if (type === "e" || value === "") return value;
  const format = formats[styleIdx] ?? 0;
  if (type === "d") return format ? SSF.format(format, new Date(value), {date1904}) : value;
  const numeric = Number(value);
  if (!Number.isFinite(numeric)) return value;
  if (format === 0 || format === "General") {
    const abs = numeric < 0 ? -numeric : numeric;
    if (abs === 0 || (abs >= 1e-4 && abs < 1e11)) return String(numeric);
  }
  return SSF.format(format, numeric, {date1904});
}

export function readOpenXml(bytes, maxCells) {
  const parts = archive(bytes);
  const book = [...relationships(parts, "").values()].find(rel => rel.kind === "officeDocument");
  if (!book) throw new Error("invalid");
  const rels = relationships(parts, book.path);
  let formats = [], cellStyles = [], shared = [], date1904 = false;
  for (const {kind, path} of rels.values()) {
    if (kind === "styles") ({ formats, cellStyles } = readStyles(parts, path));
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
    let stylesMap = null;
    const hiddenRows = [], columnRanges = [], widths = [], merges = [];
    let columnsHidden, rowHidden = false;
    let row = -1, column = -1, field = 0, inData = false, phonetic = false;
    let cellActive = false, cellRow = 0, cellType = "n", cellStyle = 0, cellValue = "", cellHasValue = false, cellFormula = "";
    function include(r, c) {
      if (r + 1 > sheet.height) sheet.height = r + 1;
      if (c + 1 > sheet.columns) sheet.columns = c + 1;
      if (!Number.isSafeInteger(r) || !Number.isSafeInteger(c) || r < 0 || c < 0 ||
          area + sheet.height * sheet.columns > maxCells) throw new Error("large");
    }
    let namespace;
    xml(parts, rel.path, el => {
      const {local, attributes:attr} = el;
      if (namespace === undefined) {
        if (local !== "worksheet" || !spreadsheetNamespace.test(el.uri)) throw new Error("invalid");
        namespace = el.uri;
        return;
      }
      if (el.uri !== namespace) return;
      if (inData) {
        switch (local) {
          case "c": {
            const ref = attr.r?.value;
            let posR, posC;
            if (ref) {
              decodeCellRefInto(ref);
              posR = parsedRefRow;
              posC = parsedRefCol;
            } else {
              posR = row;
              posC = column + 1;
            }
            include(posR, posC);
            column = posC;
            if (!rowHidden && !(columnsHidden && isHidden(columnsHidden, column))) {
              cellActive = true;
              cellRow = posR;
              cellType = attr.t?.value ?? "n";
              cellStyle = attr.s ? Number(attr.s.value) : 0;
              cellValue = "";
              cellHasValue = false;
              cellFormula = "";
            } else {
              cellActive = false;
            }
            return;
          }
          case "v":
            if (cellActive) { cellHasValue = true; field = 1; }
            return;
          case "t":
            if (!phonetic && cellActive && cellType === "inlineStr") { cellHasValue = true; field = 1; }
            return;
          case "row":
            row = attr.r ? Number(attr.r.value) - 1 : row + 1;
            column = -1;
            include(row, 0);
            rowHidden = attr.hidden?.value === "1" || attr.hidden?.value === "true";
            if (rowHidden) hiddenRows.push([row, row]);
            return;
          case "f":
            if (cellActive) field = 2;
            return;
          case "rPh":
            phonetic = true;
            return;
        }
        return;
      }
      if (local === "sheetData") {
        inData = true;
        if (columnRanges.length) columnsHidden = hiddenRuns(columnRanges);
      } else if (local === "col") {
        const start = Number(attr.min?.value), end = Number(attr.max?.value);
        if (!(Number.isSafeInteger(start) && Number.isSafeInteger(end) && start > 0 && end >= start)) throw new Error("invalid");
        if (attr.hidden?.value === "1" || attr.hidden?.value === "true") {
          columnRanges.push([start - 1, end - 1]);
        } else if (attr.width) {
          const width = Number(attr.width.value);
          if (width > 0 && width <= 255) {
            const pixels = Math.floor(width < 1 ? width * 12 : width * 7 + 5);
            widths.push([start-1,end-1,Math.max(1,pixels)]);
          }
        }
      } else if (local === "mergeCell") {
        const range = utils.decode_range(attr.ref.value);
        include(range.e.r,range.e.c);
        merges.push(range);
      }
    }, el => {
      if (el.uri !== namespace) return;
      switch (el.local) {
        case "t": case "v": case "f": field = 0; break;
        case "rPh": phonetic = false; break;
        case "sheetData": inData = false; break;
        case "c":
          if (cellActive) {
            const value = previewCell(
              sheet,
              cellText(cellType, cellValue, cellHasValue, cellStyle, cellFormula, shared, formats, date1904),
              cellFormula,
            );
            if (value) {
              (sheet.rows[cellRow] ??= [])[column] = value;
              const styleHint = cellStyles[cellStyle];
              if (styleHint) {
                stylesMap ??= Object.create(null);
                stylesMap[`${cellRow}:${column}`] = styleHint;
              }
            }
            cellActive = false;
          }
      }
    }, chunk => {
      if (!cellActive) return;
      if (field === 1) cellValue += chunk;
      else if (field === 2) cellFormula += chunk;
    });
    area += sheet.height * sheet.columns;
    if (area > maxCells) throw new Error("large");
    if (hiddenRows.length) addVisibility(sheet, "rowJumps", sheet.height, hiddenRuns(hiddenRows));
    if (columnsHidden) addVisibility(sheet, "columnJumps", sheet.columns, columnsHidden);
    applyLayout(sheet,widths,merges);
    if (stylesMap) sheet.styles = stylesMap;
    sheets.push(sheet);
  });
  if (!sheets.length) throw new Error("invalid");
  return sheets;
}
