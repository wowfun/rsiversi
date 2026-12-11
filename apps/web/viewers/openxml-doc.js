/** Direct zero-WASM OOXML (.docx and .pptx) paginated parser using fflate + saxes. */
import { unzipSync } from "fflate";
import { SaxesParser } from "saxes";

const MAX_XML_BYTES = 32 * 1024 * 1024;
const MAX_MEDIA_BYTES = 12 * 1024 * 1024;
const MAX_PARTS = 2048;

const MEDIA_MIMES = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  bmp: "image/bmp",
  svg: "image/svg+xml",
};

function readZip(bytes) {
  let xmlTotal = 0;
  let mediaTotal = 0;
  const seen = new Set();
  const raw = unzipSync(bytes, {
    filter({ name, size, originalSize, compression }) {
      const key = name.toLowerCase();
      if (seen.has(key) || (!compression && originalSize !== size)) throw new Error("invalid");
      seen.add(key);
      if (seen.size > MAX_PARTS) throw new Error("large");
      if (/\.(?:xml|rels)$/i.test(name)) {
        xmlTotal += originalSize;
        if (xmlTotal > MAX_XML_BYTES) throw new Error("large");
        return true;
      }
      if (/^(?:word|ppt)\/media\/.+\.(?:png|jpe?g|gif|webp|bmp|svg)$/i.test(name)) {
        mediaTotal += originalSize;
        if (mediaTotal > MAX_MEDIA_BYTES) return false;
        return true;
      }
      return false;
    },
  });
  const map = new Map();
  for (const [k, v] of Object.entries(raw)) map.set(k.toLowerCase(), v);
  return map;
}

function parseXml(parts, path, onOpen, onClose, onText) {
  const bytes = parts.get(path.toLowerCase());
  if (!bytes) return false;
  const le = (bytes[0] === 0xff && bytes[1] === 0xfe) || (bytes[0] === 60 && bytes[1] === 0);
  const be = (bytes[0] === 0xfe && bytes[1] === 0xff) || (bytes[0] === 0 && bytes[1] === 60);
  const text = new TextDecoder(le ? "utf-16le" : be ? "utf-16be" : "utf-8", { fatal: true }).decode(bytes);
  const parser = new SaxesParser({ xmlns: true });
  if (onOpen) parser.on("opentag", onOpen);
  if (onClose) parser.on("closetag", onClose);
  if (onText) {
    parser.on("text", onText);
    parser.on("cdata", onText);
  }
  parser.write(text).close();
  return true;
}

function readRels(parts, ownerPath) {
  const slash = ownerPath.lastIndexOf("/") + 1;
  const dir = ownerPath.slice(0, slash);
  const relsPath = `${dir}_rels/${ownerPath.slice(slash)}.rels`;
  const map = new Map();
  parseXml(parts, relsPath, tag => {
    if (tag.local !== "Relationship") return;
    const id = tag.attributes.Id?.value;
    const target = tag.attributes.Target?.value;
    const mode = tag.attributes.TargetMode?.value;
    const type = tag.attributes.Type?.value ?? "";
    if (!id || !target || mode === "External") return;
    const segs = target.startsWith("/") ? [] : dir.split("/").filter(Boolean);
    for (const part of target.split("/")) {
      if (!part || part === ".") continue;
      if (part === "..") segs.pop();
      else segs.push(part);
    }
    map.set(id, { kind: type.split("/").pop() ?? "", path: segs.join("/").toLowerCase() });
  });
  return map;
}

function mediaMimeFor(path) {
  const ext = /\.([a-z0-9]+)$/i.exec(path)?.[1]?.toLowerCase();
  return (ext && MEDIA_MIMES[ext]) || "application/octet-stream";
}

function attrVal(attrs, local) {
  if (!attrs) return undefined;
  if (attrs[local]) return attrs[local].value;
  for (const key in attrs) {
    if (attrs[key]?.local === local) return attrs[key].value;
  }
  return undefined;
}

function headingLevelFromStyle(styleId) {
  if (!styleId) return 0;
  const norm = styleId.toLowerCase();
  if (norm === "title") return 1;
  if (norm === "subtitle") return 2;
  const m = /^heading(\d)$/i.exec(styleId) ?? /^h(\d)$/i.exec(styleId);
  return m ? Math.min(6, Math.max(1, Number(m[1]))) : 0;
}

/** Parses a .docx buffer into paginated structured blocks and embedded images. */
export function readDocx(bytes) {
  const parts = readZip(bytes);
  if (!parts.has("word/document.xml")) throw new Error("invalid");

  const docRels = readRels(parts, "word/document.xml");
  const styleHeadings = new Map();
  let curStyleId = null;
  parseXml(
    parts,
    "word/styles.xml",
    tag => {
      if (tag.local === "style") {
        curStyleId = attrVal(tag.attributes, "styleId") ?? null;
      } else if (curStyleId && tag.local === "name") {
        const val = attrVal(tag.attributes, "val") ?? "";
        const lvl = headingLevelFromStyle(val.replace(/\s+/g, ""));
        if (lvl > 0) styleHeadings.set(curStyleId, lvl);
      } else if (curStyleId && tag.local === "outlineLvl") {
        const lvl = Number(attrVal(tag.attributes, "val") ?? "");
        if (Number.isInteger(lvl) && lvl >= 0 && lvl <= 5) {
          styleHeadings.set(curStyleId, lvl + 1);
        }
      }
    },
    tag => {
      if (tag.local === "style") curStyleId = null;
    },
  );

  const pages = [[]];
  let pageWeight = 0;
  const MAX_PAGE_WEIGHT = 42;
  const media = {};
  const addBlock = (block, weight) => {
    if (pageWeight > 0 && pageWeight + weight > MAX_PAGE_WEIGHT) {
      pages.push([]);
      pageWeight = 0;
    }
    pages[pages.length - 1].push(block);
    pageWeight += weight;
  };
  const forceBreak = () => {
    if (pages[pages.length - 1].length > 0) {
      pages.push([]);
      pageWeight = 0;
    }
  };

  let inTable = false;
  let tableRows = [];
  let curRow = null;
  let curCell = null;
  let curPara = null;
  let curRun = null;
  let captureText = false;

  const commitParagraph = para => {
    const runs = para.runs.filter(r => r.text.length > 0);
    if (runs.length === 0 && para.images.length === 0) {
      if (para.pageBreak) forceBreak();
      return;
    }
    if (curCell) {
      curCell.push(runs.map(r => r.text).join(""));
      return;
    }
    const textLen = runs.reduce((acc, r) => acc + r.text.length, 0);
    const lines = Math.max(1, Math.ceil(textLen / 82));
    if (runs.length > 0) {
      if (para.heading > 0) {
        addBlock({ kind: "heading", level: para.heading, runs }, lines + 1.5);
      } else if (para.isList) {
        addBlock({ kind: "listItem", level: para.listLevel, runs }, lines + 0.5);
      } else {
        addBlock({ kind: "paragraph", runs }, lines + 0.8);
      }
    }
    for (const imgId of para.images) {
      addBlock({ kind: "image", mediaId: imgId }, 8);
    }
    if (para.pageBreak) forceBreak();
  };

  parseXml(
    parts,
    "word/document.xml",
    tag => {
      const attrs = tag.attributes;
      switch (tag.local) {
        case "tbl":
          inTable = true;
          tableRows = [];
          break;
        case "tr":
          if (inTable) curRow = [];
          break;
        case "tc":
          if (inTable && curRow) curCell = [];
          break;
        case "p":
          curPara = { heading: 0, isList: false, listLevel: 0, runs: [], images: [], pageBreak: false };
          break;
        case "pStyle":
          if (curPara) {
            const val = attrVal(attrs, "val") ?? "";
            curPara.heading = styleHeadings.get(val) ?? headingLevelFromStyle(val);
          }
          break;
        case "numPr":
          if (curPara) curPara.isList = true;
          break;
        case "ilvl":
          if (curPara) curPara.listLevel = Math.min(4, Number(attrVal(attrs, "val") ?? 0) || 0);
          break;
        case "r":
          if (curPara) {
            curRun = { text: "", bold: false, italic: false, underline: false, strike: false, code: false, color: "" };
          }
          break;
        case "b": {
          const v = attrVal(attrs, "val");
          if (curRun && v !== "0" && v !== "false") curRun.bold = true;
          break;
        }
        case "i": {
          const v = attrVal(attrs, "val");
          if (curRun && v !== "0" && v !== "false") curRun.italic = true;
          break;
        }
        case "u":
          if (curRun && attrVal(attrs, "val") !== "none") curRun.underline = true;
          break;
        case "strike":
          if (curRun && attrVal(attrs, "val") !== "0") curRun.strike = true;
          break;
        case "color": {
          const v = attrVal(attrs, "val") ?? "";
          if (curRun && /^[0-9a-f]{6}$/i.test(v)) {
            curRun.color = "#" + v;
          }
          break;
        }
        case "rFonts":
          if (curRun && /mono|consolas|courier|menlo/i.test(attrVal(attrs, "ascii") ?? "")) {
            curRun.code = true;
          }
          break;
        case "t":
          if (curRun) captureText = true;
          break;
        case "tab":
          if (curRun) curRun.text += "\t";
          break;
        case "br":
          if (attrVal(attrs, "type") === "page") {
            if (curPara) curPara.pageBreak = true;
            else forceBreak();
          } else if (curRun) {
            curRun.text += "\n";
          }
          break;
        case "blip": {
          const embed = Object.values(attrs).find(a => a.local === "embed")?.value;
          const rel = embed ? docRels.get(embed) : undefined;
          const imgBytes = rel ? parts.get(rel.path) : undefined;
          if (curPara && rel && imgBytes) {
            if (!media[embed]) media[embed] = { mime: mediaMimeFor(rel.path), bytes: imgBytes };
            curPara.images.push(embed);
          }
          break;
        }
      }
    },
    tag => {
      switch (tag.local) {
        case "t":
          captureText = false;
          break;
        case "r":
          if (curPara && curRun && curRun.text.length > 0) curPara.runs.push(curRun);
          curRun = null;
          break;
        case "p":
          if (curPara) commitParagraph(curPara);
          curPara = null;
          break;
        case "tc":
          if (curRow && curCell) curRow.push(curCell.join(" ").trim());
          curCell = null;
          break;
        case "tr":
          if (inTable && curRow) tableRows.push(curRow);
          curRow = null;
          break;
        case "tbl":
          if (inTable && tableRows.length > 0) {
            addBlock({ kind: "table", rows: tableRows }, Math.min(18, tableRows.length * 1.6 + 2));
          }
          inTable = false;
          tableRows = [];
          break;
      }
    },
    chunk => {
      if (captureText && curRun) curRun.text += chunk;
    },
  );

  const nonEmpty = pages.filter(p => p.length > 0);
  return {
    kind: "docx",
    pages: nonEmpty.length > 0 ? nonEmpty : [[]],
    media,
  };
}

/** Parses a .pptx buffer into ordered 16:9 slide descriptors. */
export function readPptx(bytes) {
  const parts = readZip(bytes);
  if (!parts.has("ppt/presentation.xml")) throw new Error("invalid");

  const presRels = readRels(parts, "ppt/presentation.xml");
  const slidePaths = [];
  parseXml(parts, "ppt/presentation.xml", tag => {
    if (tag.local !== "sldId") return;
    const rid = Object.values(tag.attributes).find(a => a.local === "id" && a.uri.endsWith("/relationships"))?.value;
    const rel = rid ? presRels.get(rid) : undefined;
    if (rel && parts.has(rel.path)) slidePaths.push(rel.path);
  });

  if (slidePaths.length === 0) {
    for (const key of Array.from(parts.keys()).sort()) {
      if (/^ppt\/slides\/slide\d+\.xml$/.test(key)) slidePaths.push(key);
    }
  }

  const media = {};
  const slides = [];
  for (let idx = 0; idx < slidePaths.length; idx++) {
    const slidePath = slidePaths[idx];
    const slideRels = readRels(parts, slidePath);
    const blocks = [];
    const tables = [];
    const images = [];
    let curPara = null;
    let curText = "";
    let inText = false;
    let isTitleShape = false;
    let inTbl = false;
    let tblRows = [];
    let curRow = null;
    let curCell = null;

    parseXml(
      parts,
      slidePath,
      tag => {
        switch (tag.local) {
          case "sp":
            isTitleShape = false;
            break;
          case "ph": {
            const type = attrVal(tag.attributes, "type") ?? "";
            if (type === "title" || type === "ctrTitle") isTitleShape = true;
            break;
          }
          case "tbl":
            inTbl = true;
            tblRows = [];
            break;
          case "tr":
            if (inTbl) curRow = [];
            break;
          case "tc":
            if (inTbl && curRow) curCell = [];
            break;
          case "p":
            curPara = { level: 0, text: "", isTitle: isTitleShape };
            break;
          case "pPr":
            if (curPara) curPara.level = Math.min(4, Number(attrVal(tag.attributes, "lvl") ?? 0) || 0);
            break;
          case "t":
            inText = true;
            curText = "";
            break;
          case "blip": {
            const embed = Object.values(tag.attributes).find(a => a.local === "embed")?.value;
            const rel = embed ? slideRels.get(embed) : undefined;
            const imgBytes = rel ? parts.get(rel.path) : undefined;
            if (rel && imgBytes) {
              const key = `${idx}:${embed}`;
              if (!media[key]) media[key] = { mime: mediaMimeFor(rel.path), bytes: imgBytes };
              images.push(key);
            }
            break;
          }
        }
      },
      tag => {
        switch (tag.local) {
          case "t":
            if (curPara) curPara.text += curText;
            inText = false;
            curText = "";
            break;
          case "p":
            if (curPara && curPara.text.trim()) {
              if (curCell) curCell.push(curPara.text.trim());
              else blocks.push(curPara);
            }
            curPara = null;
            break;
          case "tc":
            if (curRow && curCell) curRow.push(curCell.join(" ").trim());
            curCell = null;
            break;
          case "tr":
            if (inTbl && curRow) tblRows.push(curRow);
            curRow = null;
            break;
          case "tbl":
            if (inTbl && tblRows.length > 0) tables.push(tblRows);
            inTbl = false;
            tblRows = [];
            break;
        }
      },
      chunk => {
        if (inText) curText += chunk;
      },
    );

    const titleBlock = blocks.find(b => b.isTitle);
    slides.push({
      index: idx + 1,
      title: titleBlock?.text ?? `Slide ${idx + 1}`,
      blocks: blocks.filter(b => b !== titleBlock),
      tables,
      images,
    });
  }

  return { kind: "pptx", slides, media };
}
