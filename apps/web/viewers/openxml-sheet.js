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

function decodeXmlBytes(bytes) {
  const le = bytes[0] === 0xff && bytes[1] === 0xfe || bytes[0] === 60 && bytes[1] === 0;
  const be = bytes[0] === 0xfe && bytes[1] === 0xff || bytes[0] === 0 && bytes[1] === 60;
  return new TextDecoder(le ? "utf-16le" : be ? "utf-16be" : "utf-8", {fatal:true}).decode(bytes);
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

function xmlFast(parts, path, open, close, text) {
  const bytes = parts.get(path.toLowerCase());
  if (!bytes) throw new Error("invalid");
  const parser = new SaxesParser({ xmlns:false });
  parser.on("opentag", open);
  if (close) parser.on("closetag", close);
  if (text) { parser.on("text", text); parser.on("cdata", text); }
  parser.write(decodeXmlBytes(bytes)).close();
}

function localTag(name) {
  const colon = name.indexOf(":");
  return colon >= 0 ? name.slice(colon + 1) : name;
}

let _cellR = -1;
let _cellC = -1;
function decodeCellRef(ref) {
  let i = 0;
  const len = ref.length;
  if (i < len && ref.charCodeAt(i) === 36) i++;
  let col = 0;
  let colChars = 0;
  while (i < len) {
    let c = ref.charCodeAt(i);
    if (c >= 97 && c <= 122) c -= 32;
    if (c < 65 || c > 90) break;
    col = col * 26 + (c - 64);
    colChars++;
    i++;
  }
  if (colChars === 0) return false;
  if (i < len && ref.charCodeAt(i) === 36) i++;
  let row = 0;
  let rowChars = 0;
  while (i < len) {
    const d = ref.charCodeAt(i) - 48;
    if (d < 0 || d > 9) return false;
    row = row * 10 + d;
    rowChars++;
    i++;
  }
  if (rowChars === 0 || row < 1) return false;
  _cellC = col - 1;
  _cellR = row - 1;
  return true;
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
  xmlFast(parts, path, tag => {
    const local = localTag(tag.name);
    if (local === "si") value = "";
    else if (local === "rPh") phonetic = true;
    else if (local === "t") capture = !phonetic;
  }, tag => {
    const local = localTag(tag.name);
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
  xmlFast(
    parts,
    path,
    tag => {
      const local = localTag(tag.name);
      const attrs = tag.attributes;
      if (local === "numFmt") {
        custom.set(Number(attrs.numFmtId), attrs.formatCode);
      } else if (local === "fonts") {
        section = "fonts";
      } else if (local === "fills") {
        section = "fills";
      } else if (local === "cellXfs") {
        section = "cellXfs";
      } else if (section === "fonts" && local === "font") {
        curFont = { bold: false, italic: false };
      } else if (curFont && local === "b" && attrs.val !== "0" && attrs.val !== "false") {
        curFont.bold = true;
      } else if (curFont && local === "i" && attrs.val !== "0" && attrs.val !== "false") {
        curFont.italic = true;
      } else if (section === "fills" && local === "fill") {
        curFill = { pattern: "", color: "" };
      } else if (curFill && local === "patternFill") {
        curFill.pattern = attrs.patternType ?? "";
      } else if (curFill && local === "fgColor") {
        const rgb = attrs.rgb ?? "";
        if (/^[0-9a-f]{8}$/i.test(rgb)) curFill.color = "#" + rgb.slice(2);
        else if (/^[0-9a-f]{6}$/i.test(rgb)) curFill.color = "#" + rgb;
      } else if (section === "cellXfs" && local === "xf") {
        curXf = {
          numFmtId: Number(attrs.numFmtId ?? 0),
          fontId: Number(attrs.fontId ?? -1),
          fillId: Number(attrs.fillId ?? -1),
          align: "",
        };
      } else if (curXf && local === "alignment") {
        curXf.align = attrs.horizontal ?? "";
      }
    },
    tag => {
      const local = localTag(tag.name);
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
  if (!Number.isFinite(numeric)) return value;
  if (format === 0 || format === "General") {
    const abs = numeric < 0 ? -numeric : numeric;
    if (abs === 0 || (abs >= 1e-4 && abs < 1e11)) return String(numeric);
  }
  return SSF.format(format, numeric, {date1904});
}

function decodeXmlEntities(str) {
  if (str.indexOf("&") < 0) return str;
  return str.replace(/&(?:#(\d+)|#x([0-9a-fA-F]+)|lt|gt|amp|quot|apos);/g, (m, dec, hex) => {
    if (dec) return String.fromCodePoint(parseInt(dec, 10));
    if (hex) return String.fromCodePoint(parseInt(hex, 16));
    if (m === "&lt;") return "<";
    if (m === "&gt;") return ">";
    if (m === "&amp;") return "&";
    if (m === "&quot;") return '"';
    return "'";
  });
}

function readTagAttr(xmlStr, start, end, name) {
  const nLen = name.length;
  const c0 = name.charCodeAt(0);
  let i = start;
  while (i < end) {
    const ch = xmlStr.charCodeAt(i);
    if (ch === 34 || ch === 39) {
      i++;
      while (i < end && xmlStr.charCodeAt(i) !== ch) i++;
      i++;
      continue;
    }
    if (ch === c0 && i > start && xmlStr.charCodeAt(i - 1) <= 32) {
      let match = i + nLen < end;
      for (let k = 1; match && k < nLen; k++) {
        if (xmlStr.charCodeAt(i + k) !== name.charCodeAt(k)) match = false;
      }
      if (match) {
        let p = i + nLen;
        while (p < end && xmlStr.charCodeAt(p) <= 32) p++;
        if (p < end && xmlStr.charCodeAt(p) === 61) {
          p++;
          while (p < end && xmlStr.charCodeAt(p) <= 32) p++;
          const q = xmlStr.charCodeAt(p);
          if (q === 34 || q === 39) {
            const vStart = p + 1;
            const vEnd = xmlStr.indexOf(q === 34 ? '"' : "'", vStart);
            if (vEnd >= 0 && vEnd < end) return xmlStr.slice(vStart, vEnd);
          }
        }
      }
    }
    i++;
  }
  return undefined;
}

function tryFastScanWorksheet(bytes, sheet, shared, formats, cellStyles, date1904, previewCell, area, maxCells) {
  if (!bytes) throw new Error("invalid");
  const xmlStr = decodeXmlBytes(bytes);
  if (
    xmlStr.indexOf("<!") >= 0 ||
    xmlStr.indexOf("rPh") >= 0 ||
    xmlStr.indexOf("mergeCell") >= 0 ||
    xmlStr.indexOf("<col ") >= 0 ||
    xmlStr.indexOf("<col\t") >= 0 ||
    xmlStr.indexOf("<col\r") >= 0 ||
    xmlStr.indexOf("<col\n") >= 0
  ) {
    return false;
  }
  if (xmlStr.indexOf("&") >= 0 && /&(?!(?:#\d+|#x[0-9a-fA-F]+|lt|gt|amp|quot|apos);)/.test(xmlStr)) {
    return false;
  }

  // Locate root <worksheet ...> element (skipping XML declaration / PIs).
  let p = 0;
  const totalLen = xmlStr.length;
  let rootStart = -1;
  while (p < totalLen) {
    const lt = xmlStr.indexOf("<", p);
    if (lt < 0) return false;
    if (xmlStr.charCodeAt(lt + 1) === 63) {
      const endPi = xmlStr.indexOf("?>", lt + 2);
      if (endPi < 0) return false;
      p = endPi + 2;
      continue;
    }
    rootStart = lt;
    break;
  }
  if (rootStart < 0 || !xmlStr.startsWith("<worksheet", rootStart)) return false;
  const afterRootName = xmlStr.charCodeAt(rootStart + 10);
  if (afterRootName > 32 && afterRootName !== 62 && afterRootName !== 47) return false;
  const rootGt = xmlStr.indexOf(">", rootStart + 10);
  if (rootGt < 0) return false;
  const rootNs = readTagAttr(xmlStr, rootStart + 10, rootGt, "xmlns");
  if (!rootNs || !spreadsheetNamespace.test(rootNs)) return false;

  const sdOpen = xmlStr.indexOf("<sheetData", rootGt + 1);
  if (sdOpen < 0) return false;
  const afterSd = xmlStr.charCodeAt(sdOpen + 10);
  if (afterSd > 32 && afterSd !== 62 && afterSd !== 47) return false;
  const sdGt = xmlStr.indexOf(">", sdOpen + 10);
  if (sdGt < 0) return false;
  if (xmlStr.charCodeAt(sdGt - 1) === 47) {
    return true;
  }
  const sdEnd = xmlStr.indexOf("</sheetData>", sdGt + 1);
  if (sdEnd < 0) return false;

  let maxH = 1;
  let maxC = 1;
  const rows = [];
  let stylesMap = null;
  const hiddenRows = [];
  let row = -1;
  let column = -1;
  let rowHidden = false;
  let activeCell = false;
  let cRow = 0;
  let cCol = 0;
  const scratchCell = { type: "n", style: 0, formula: "", value: undefined };

  const includeFast = (r, c) => {
    if (r + 1 > maxH) maxH = r + 1;
    if (c + 1 > maxC) maxC = c + 1;
    if (
      !Number.isSafeInteger(r) ||
      !Number.isSafeInteger(c) ||
      r < 0 ||
      c < 0 ||
      area + maxH * maxC > maxCells
    ) {
      throw new Error("large");
    }
  };

  let pos = sdGt + 1;
  while (pos < sdEnd) {
    const lt = xmlStr.indexOf("<", pos);
    if (lt < 0 || lt >= sdEnd) break;
    const ch1 = xmlStr.charCodeAt(lt + 1);

    // Closing tag </...>
    if (ch1 === 47) {
      const ch2 = xmlStr.charCodeAt(lt + 2);
      if (ch2 === 99 && xmlStr.charCodeAt(lt + 3) === 62) {
        // </c>
        if (activeCell) {
          const val = previewCell(cellText(scratchCell, shared, formats, date1904), scratchCell.formula);
          if (val) {
            (rows[cRow] ??= [])[cCol] = val;
            const styleHint = cellStyles[scratchCell.style];
            if (styleHint) {
              stylesMap ??= Object.create(null);
              stylesMap[`${cRow}:${cCol}`] = styleHint;
            }
          }
          activeCell = false;
        }
        pos = lt + 4;
        continue;
      }
      const gt = xmlStr.indexOf(">", lt + 2);
      if (gt < 0 || gt >= sdEnd) return false;
      pos = gt + 1;
      continue;
    }

    const gt = xmlStr.indexOf(">", lt + 1);
    if (gt < 0 || gt >= sdEnd) return false;
    const selfClose = xmlStr.charCodeAt(gt - 1) === 47;

    // <c ...>
    if (ch1 === 99) {
      const ch2 = xmlStr.charCodeAt(lt + 2);
      if (ch2 <= 32 || ch2 === 62 || ch2 === 47) {
        const ref = readTagAttr(xmlStr, lt + 2, gt, "r");
        let posR = row;
        let posC = column + 1;
        if (ref) {
          if (decodeCellRef(ref)) {
            posR = _cellR;
            posC = _cellC;
          } else {
            const decoded = utils.decode_cell(ref);
            posR = decoded.r;
            posC = decoded.c;
          }
        }
        includeFast(posR, posC);
        column = posC;
        if (!selfClose && !rowHidden) {
          const tAttr = readTagAttr(xmlStr, lt + 2, gt, "t");
          const sAttr = readTagAttr(xmlStr, lt + 2, gt, "s");
          cRow = posR;
          cCol = posC;
          scratchCell.type = tAttr ?? "n";
          scratchCell.style = sAttr ? Number(sAttr) : 0;
          scratchCell.formula = "";
          scratchCell.value = undefined;
          activeCell = true;
        } else {
          activeCell = false;
        }
        pos = gt + 1;
        continue;
      }
    }

    // <v>...</v>
    if (ch1 === 118) {
      const ch2 = xmlStr.charCodeAt(lt + 2);
      if (ch2 <= 32 || ch2 === 62 || ch2 === 47) {
        if (selfClose) {
          if (activeCell) scratchCell.value ??= "";
          pos = gt + 1;
          continue;
        }
        const closeV = xmlStr.indexOf("</v>", gt + 1);
        if (closeV < 0 || closeV > sdEnd) return false;
        if (activeCell) {
          const raw = xmlStr.slice(gt + 1, closeV);
          scratchCell.value = raw.indexOf("&") >= 0 ? decodeXmlEntities(raw) : raw;
        }
        pos = closeV + 4;
        continue;
      }
    }

    // <t>...</t> or <t xml:space="preserve">...</t>
    if (ch1 === 116) {
      const ch2 = xmlStr.charCodeAt(lt + 2);
      if (ch2 <= 32 || ch2 === 62 || ch2 === 47) {
        if (selfClose) {
          if (activeCell && scratchCell.type === "inlineStr") scratchCell.value ??= "";
          pos = gt + 1;
          continue;
        }
        const closeT = xmlStr.indexOf("</t>", gt + 1);
        if (closeT < 0 || closeT > sdEnd) return false;
        if (activeCell && scratchCell.type === "inlineStr") {
          const raw = xmlStr.slice(gt + 1, closeT);
          const dec = raw.indexOf("&") >= 0 ? decodeXmlEntities(raw) : raw;
          scratchCell.value = scratchCell.value === undefined ? dec : scratchCell.value + dec;
        }
        pos = closeT + 4;
        continue;
      }
    }

    // <f ...>...</f>
    if (ch1 === 102) {
      const ch2 = xmlStr.charCodeAt(lt + 2);
      if (ch2 <= 32 || ch2 === 62 || ch2 === 47) {
        if (selfClose) {
          pos = gt + 1;
          continue;
        }
        const closeF = xmlStr.indexOf("</f>", gt + 1);
        if (closeF < 0 || closeF > sdEnd) return false;
        if (activeCell) {
          const raw = xmlStr.slice(gt + 1, closeF);
          scratchCell.formula = raw.indexOf("&") >= 0 ? decodeXmlEntities(raw) : raw;
        }
        pos = closeF + 4;
        continue;
      }
    }

    // <row ...>
    if (
      ch1 === 114 &&
      xmlStr.charCodeAt(lt + 2) === 111 &&
      xmlStr.charCodeAt(lt + 3) === 119
    ) {
      const ch4 = xmlStr.charCodeAt(lt + 4);
      if (ch4 <= 32 || ch4 === 62 || ch4 === 47) {
        const rAttr = readTagAttr(xmlStr, lt + 4, gt, "r");
        row = rAttr ? Number(rAttr) - 1 : row + 1;
        column = -1;
        includeFast(row, 0);
        const hAttr = readTagAttr(xmlStr, lt + 4, gt, "hidden");
        rowHidden = hAttr === "1" || hAttr === "true";
        if (rowHidden) hiddenRows.push([row, row]);
        pos = gt + 1;
        continue;
      }
    }

    pos = gt + 1;
  }

  sheet.height = maxH;
  sheet.columns = maxC;
  sheet.rows = rows;
  if (hiddenRows.length) addVisibility(sheet, "rowJumps", sheet.height, hiddenRuns(hiddenRows));
  if (stylesMap) sheet.styles = stylesMap;
  return true;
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
    if (
      tryFastScanWorksheet(
        parts.get(rel.path.toLowerCase()),
        sheet,
        shared,
        formats,
        cellStyles,
        date1904,
        previewCell,
        area,
        maxCells,
      )
    ) {
      area += sheet.height * sheet.columns;
      if (area > maxCells) throw new Error("large");
      sheets.push(sheet);
      return;
    }
    let stylesMap = null;
    const hiddenRows = [], columnRanges = [];
    let columnsHidden, rowHidden = false;
    let row = -1, column = -1, cell, field, inData = false, phonetic = false;
    function include(r, c) {
      sheet.height = Math.max(sheet.height, r + 1);
      sheet.columns = Math.max(sheet.columns, c + 1);
      if (!Number.isSafeInteger(r) || !Number.isSafeInteger(c) || r < 0 || c < 0 ||
          area + sheet.height * sheet.columns > maxCells) throw new Error("large");
    }
    let rootValidated = false;
    let rootValid = false;
    let rootPrefix = "";
    xmlFast(parts, rel.path, el => {
      const rawName = el.name;
      const colon = rawName.indexOf(":");
      if (!rootValidated) {
        rootValidated = true;
        rootPrefix = colon >= 0 ? rawName.slice(0, colon) : "";
        const localRoot = colon >= 0 ? rawName.slice(colon + 1) : rawName;
        const ns = rootPrefix ? el.attributes["xmlns:" + rootPrefix] : el.attributes.xmlns;
        rootValid = localRoot === "worksheet" && typeof ns === "string" && spreadsheetNamespace.test(ns);
        return;
      }
      if (!rootValid) return;
      if (rootPrefix) {
        if (colon !== rootPrefix.length || !rawName.startsWith(rootPrefix)) return;
      } else if (colon >= 0) {
        return;
      }
      const local = colon >= 0 ? rawName.slice(colon + 1) : rawName;
      const attr = el.attributes;
      if (inData) {
        switch (local) {
          case "c": {
            let posR = row;
            let posC = column + 1;
            const ref = attr.r;
            if (ref) {
              if (decodeCellRef(ref)) {
                posR = _cellR;
                posC = _cellC;
              } else {
                const pos = utils.decode_cell(ref);
                posR = pos.r;
                posC = pos.c;
              }
            }
            include(posR, posC);
            column = posC;
            if (!rowHidden && !(columnsHidden && isHidden(columnsHidden, column))) {
              cell = {row:posR, type:attr.t ?? "n", style:attr.s ? Number(attr.s) : 0, formula:""};
            }
            return;
          }
          case "v":
            if (cell) { cell.value ??= ""; field = "value"; }
            return;
          case "t":
            if (!phonetic && cell?.type === "inlineStr") { cell.value ??= ""; field = "value"; }
            return;
          case "row":
            row = attr.r ? Number(attr.r) - 1 : row + 1;
            column = -1;
            include(row, 0);
            rowHidden = attr.hidden === "1" || attr.hidden === "true";
            if (rowHidden) hiddenRows.push([row, row]);
            return;
          case "f":
            field = "formula";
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
      } else if (local === "col" && (attr.hidden === "1" || attr.hidden === "true")) {
        const start = Number(attr.min), end = Number(attr.max);
        if (!(Number.isSafeInteger(start) && Number.isSafeInteger(end) && start > 0 && end >= start)) throw new Error("invalid");
        columnRanges.push([start - 1, end - 1]);
      } else if (local === "mergeCell") {
        const {e} = utils.decode_range(attr.ref);
        include(e.r, e.c);
      }
    }, el => {
      if (!rootValid) return;
      const rawName = el.name;
      const colon = rawName.indexOf(":");
      if (rootPrefix) {
        if (colon !== rootPrefix.length || !rawName.startsWith(rootPrefix)) return;
      } else if (colon >= 0) {
        return;
      }
      const local = colon >= 0 ? rawName.slice(colon + 1) : rawName;
      switch (local) {
        case "t": case "v": case "f": field = undefined; break;
        case "rPh": phonetic = false; break;
        case "sheetData": inData = false; break;
        case "c":
          if (cell) {
            const value = previewCell(cellText(cell, shared, formats, date1904), cell.formula);
            if (value) {
              (sheet.rows[cell.row] ??= [])[column] = value;
              const styleHint = cellStyles[cell.style];
              if (styleHint) {
                stylesMap ??= Object.create(null);
                stylesMap[`${cell.row}:${column}`] = styleHint;
              }
            }
            cell = undefined;
          }
      }
    }, chunk => { if (cell && field) cell[field] += chunk; });
    area += sheet.height * sheet.columns;
    if (area > maxCells) throw new Error("large");
    if (hiddenRows.length) addVisibility(sheet, "rowJumps", sheet.height, hiddenRuns(hiddenRows));
    if (columnsHidden) addVisibility(sheet, "columnJumps", sheet.columns, columnsHidden);
    if (stylesMap) sheet.styles = stylesMap;
    sheets.push(sheet);
  });
  if (!sheets.length) throw new Error("invalid");
  return sheets;
}
