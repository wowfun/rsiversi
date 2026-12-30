import assert from "node:assert/strict";
import test from "node:test";
import { strToU8, zipSync, zlibSync } from "fflate";
import { readDocx, readPptx } from "../viewers/openxml-doc.js";
import { readPdf } from "../viewers/pdf-parser.js";
import { readOpenXml } from "../viewers/openxml-sheet.js";
import { innerChange, languageFromPath, scanCarry, tokenizeLine } from "../src/primitives/syntax-highlight.ts";
import { StreamingDiffParser, MAXIMUM_DIFF_LINE_BYTES } from "../src/models/review-diff.ts";
import { reviewLayout, pageBlocks } from "../src/plugins/review-lines.ts";

function lineTokens(line, lang, state = {}) {
  const result = [];
  tokenizeLine(line, lang, state, (kind, start, end) => result.push({kind,start,end}));
  return result;
}

function splitRows(page) {
  const rows = [];
  for (const {hunk, left, right, count} of page) {
    for (let i = 0; i < count; i++) {
      rows.push({
        left:left === null ? null : hunk.lines[left + i],
        right:right === null ? null : hunk.lines[right + i],
      });
    }
  }
  return rows;
}

function buildSamplePdf(pageTexts, rotate = 0) {
  const chunks = [];
  const offsets = [0];
  let len = 0;
  const push = data => {
    const bytes = typeof data === "string" ? strToU8(data) : data;
    chunks.push(bytes);
    len += bytes.byteLength;
  };
  const addObj = (id, body) => {
    offsets[id] = len;
    push(`${id} 0 obj\n`);
    push(body);
    push("\nendobj\n");
  };

  push("%PDF-1.4\n");
  // 1: Catalog, 2: Pages, 3: Font, then pairs (pageId, contentId)
  const pageIds = pageTexts.map((_, i) => 4 + i * 2);
  addObj(1, "<< /Type /Catalog /Pages 2 0 R >>");
  addObj(
    2,
    `<< /Type /Pages /Kids [${pageIds.map(id => `${id} 0 R`).join(" ")}] /Count ${pageIds.length} >>`,
  );
  addObj(3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>");

  pageTexts.forEach((text, idx) => {
    const pageId = 4 + idx * 2;
    const contentId = pageId + 1;
    const streamSrc = `0.95 0.96 0.98 rg 40 700 500 30 re f 0 0 0 rg BT /F1 16 Tf 50 710 Td (${text}) Tj ET`;
    const compressed = zlibSync(strToU8(streamSrc));
    addObj(
      pageId,
      `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Rotate ${rotate} /Resources << /Font << /F1 3 0 R >> >> /Contents ${contentId} 0 R >>`,
    );
    offsets[contentId] = len;
    push(`${contentId} 0 obj\n<< /Length ${compressed.byteLength} /Filter /FlateDecode >>\nstream\n`);
    push(compressed);
    push("\nendstream\nendobj\n");
  });

  const xrefOff = len;
  const count = offsets.length;
  push(`xref\n0 ${count}\n0000000000 65535 f \n`);
  for (let i = 1; i < count; i++) {
    push(`${String(offsets[i]).padStart(10, "0")} 00000 n \n`);
  }
  push(`trailer\n<< /Size ${count} /Root 1 0 R >>\nstartxref\n${xrefOff}\n%%EOF\n`);

  const out = new Uint8Array(len);
  let pos = 0;
  for (const part of chunks) {
    out.set(part, pos);
    pos += part.byteLength;
  }
  return out;
}

test("readPdf decompresses /FlateDecode streams, extracts rotated page geometry, rects, and selectable text", () => {
  const bytes = buildSamplePdf(["Quarterly Latency Audit", "Page Two Findings"], 90);
  const parsed = readPdf(bytes);
  assert.equal(parsed.kind, "pdf");
  assert.equal(parsed.pageCount, 2);
  assert.equal(parsed.pages[0].width, 612);
  assert.equal(parsed.pages[0].height, 792);
  assert.equal(parsed.pages[0].rotate, 90);
  assert.equal(parsed.pages[0].rects.length, 1);
  assert.equal(parsed.pages[0].texts[0].str, "Quarterly Latency Audit");
  assert.equal(parsed.pages[0].texts[0].bold, true);
  assert.equal(parsed.pages[1].texts[0].str, "Page Two Findings");
});

test("readPdf lazily decodes page content streams on demand without inflating untouched pages", () => {
  const chunks = [];
  const offsets = [0];
  let len = 0;
  const push = data => {
    const bytes = typeof data === "string" ? strToU8(data) : data;
    chunks.push(bytes);
    len += bytes.byteLength;
  };
  const addObj = (id, body) => {
    offsets[id] = len;
    push(`${id} 0 obj\n`);
    push(body);
    push("\nendobj\n");
  };
  push("%PDF-1.4\n");
  addObj(1, "<< /Type /Catalog /Pages 2 0 R >>");
  addObj(2, "<< /Type /Pages /Kids [4 0 R 6 0 R 8 0 R] /Count 3 >>");
  addObj(3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>");
  const validStream = zlibSync(strToU8("BT /F1 12 Tf 40 700 Td (Page One Ready) Tj ET"));
  const pageTwoStream = zlibSync(strToU8("BT /F1 12 Tf 40 700 Td (Page Two Ready) Tj ET"));
  // Corrupt /FlateDecode bytes on page 3 prove readPdf + reading pages 0..1 never inflate page 3.
  const corruptStream = new Uint8Array([0xff, 0x00, 0xaa, 0xbb, 0xcc, 0xdd]);
  const streams = [validStream, pageTwoStream, corruptStream];
  streams.forEach((streamBytes, idx) => {
    const pageId = 4 + idx * 2;
    const contentId = pageId + 1;
    addObj(pageId, `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents ${contentId} 0 R >>`);
    offsets[contentId] = len;
    push(`${contentId} 0 obj\n<< /Length ${streamBytes.byteLength} /Filter /FlateDecode >>\nstream\n`);
    push(streamBytes);
    push("\nendstream\nendobj\n");
  });
  push("trailer\n<< /Root 1 0 R >>\n%%EOF\n");
  const pdf = new Uint8Array(len);
  let pos = 0;
  for (const part of chunks) {
    pdf.set(part, pos);
    pos += part.byteLength;
  }
  const parsed = readPdf(pdf);
  assert.equal(parsed.pageCount, 3);
  assert.equal(parsed.pages[0].texts[0].str, "Page One Ready");
  assert.equal(parsed.pages[1].texts[0].str, "Page Two Ready");
  assert.throws(() => parsed.pages[2].texts);
});

test("readPdf uses O(1) xref indexing and /ToUnicode CMap across 800-page manuals", () => {
  const pageCount = 800;
  const chunks = [];
  const offsets = [0];
  let len = 0;
  const push = d => {
    const b = typeof d === "string" ? strToU8(d) : d;
    chunks.push(b);
    len += b.byteLength;
  };
  const addObj = (id, body) => {
    offsets[id] = len;
    push(`${id} 0 obj\n${body}\nendobj\n`);
  };
  push("%PDF-1.4\n");
  const cmapComp = zlibSync(strToU8("1 beginbfrange <20> <7E> <0020> endbfrange"));
  const pageIds = Array.from({ length: pageCount }, (_, i) => 5 + i * 2);
  addObj(1, "<< /Type /Catalog /Pages 2 0 R >>");
  addObj(2, `<< /Type /Pages /MediaBox [0 0 612 792] /Kids [${pageIds.map(id => `${id} 0 R`).join(" ")}] /Count ${pageCount} >>`);
  addObj(3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 4 0 R >>");
  offsets[4] = len;
  push(`4 0 obj\n<< /Length ${cmapComp.byteLength} /Filter /FlateDecode >>\nstream\n`);
  push(cmapComp);
  push("\nendstream\nendobj\n");
  for (let p = 0; p < pageCount; p++) {
    const pid = 5 + p * 2;
    const cid = pid + 1;
    const comp = zlibSync(strToU8(`BT /F1 11 Tf 40 720 Td (Manual Page ${p + 1}) Tj ET`));
    addObj(pid, `<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> /Contents ${cid} 0 R >>`);
    offsets[cid] = len;
    push(`${cid} 0 obj\n<< /Length ${comp.byteLength} /Filter /FlateDecode >>\nstream\n`);
    push(comp);
    push("\nendstream\nendobj\n");
  }
  const xrefOff = len;
  const count = offsets.length;
  push(`xref\n0 ${count}\n0000000000 65535 f \n`);
  for (let i = 1; i < count; i++) push(`${String(offsets[i]).padStart(10, "0")} 00000 n \n`);
  push(`trailer\n<< /Size ${count} /Root 1 0 R >>\nstartxref\n${xrefOff}\n%%EOF\n`);
  const bytes = new Uint8Array(len);
  let pos = 0;
  for (const part of chunks) { bytes.set(part, pos); pos += part.byteLength; }

  const parsed = readPdf(bytes);
  assert.equal(parsed.pageCount, 800);
  assert.equal(parsed.pages[0].width, 612);
  assert.equal(parsed.pages[0].texts[0].str, "Manual Page 1");
  assert.equal(parsed.pages[799].texts[0].str, "Manual Page 800");
});

test("readPdf applies non-identity /ToUnicode CMap remappings over fast-path literal strings", () => {
  const chunks = [];
  const offsets = [0];
  let len = 0;
  const push = d => { const b = typeof d === "string" ? strToU8(d) : d; chunks.push(b); len += b.byteLength; };
  const addObj = (id, body) => { offsets[id] = len; push(`${id} 0 obj\n${body}\nendobj\n`); };
  push("%PDF-1.4\n");
  const cmapComp = zlibSync(strToU8("2 beginbfchar <41> <0391> <42> <0392> endbfchar"));
  const pageComp = zlibSync(strToU8("BT /F1 12 Tf 40 700 Td (AB) Tj ET"));
  addObj(1, "<< /Type /Catalog /Pages 2 0 R >>");
  addObj(2, "<< /Type /Pages /Kids [5 0 R] /Count 1 >>");
  addObj(3, "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 4 0 R >>");
  offsets[4] = len;
  push(`4 0 obj\n<< /Length ${cmapComp.byteLength} /Filter /FlateDecode >>\nstream\n`);
  push(cmapComp);
  push("\nendstream\nendobj\n");
  addObj(5, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 6 0 R >>");
  offsets[6] = len;
  push(`6 0 obj\n<< /Length ${pageComp.byteLength} /Filter /FlateDecode >>\nstream\n`);
  push(pageComp);
  push("\nendstream\nendobj\n");
  const xrefOff = len;
  push(`xref\n0 7\n0000000000 65535 f \n`);
  for (let i = 1; i < 7; i++) push(`${String(offsets[i]).padStart(10, "0")} 00000 n \n`);
  push(`trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n${xrefOff}\n%%EOF\n`);
  const bytes = new Uint8Array(len);
  let pos = 0;
  for (const part of chunks) { bytes.set(part, pos); pos += part.byteLength; }

  const parsed = readPdf(bytes);
  assert.equal(parsed.pages[0].texts[0].str, "ΑΒ");
});

test("readPdf expands /ObjStm fallback streams and decodes multi-segment paths, TJ kerning, and q/Q color state", () => {
  const chunks = [];
  let len = 0;
  const push = d => { const b = typeof d === "string" ? strToU8(d) : d; chunks.push(b); len += b.byteLength; };
  push("%PDF-1.5\n");
  // Place Catalog (obj 1) and Pages (obj 2) inside a compressed /ObjStm (obj 10) with no ASCII xref table.
  const obj1 = "<< /Type /Catalog /Pages 2 0 R >>";
  const obj2 = "<< /Type /Pages /Kids [4 0 R] /Count 1 >>";
  const headerStr = `1 0 2 ${obj1.length + 1} `;
  const objStmPayload = zlibSync(strToU8(`${headerStr}${obj1}\n${obj2}`));
  push(`10 0 obj\n<< /Type /ObjStm /N 2 /First ${headerStr.length} /Length ${objStmPayload.byteLength} /Filter /FlateDecode >>\nstream\n`);
  push(objStmPayload);
  push("\nendstream\nendobj\n");
  push("3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n");
  const contentSrc = [
    "0.2 0.4 0.6 rg 10 20 30 40 re f",
    "q 0.8 0.1 0.1 rg BT /F1 12 Tf 40 700 Td [(Ker) -40 (ned)] TJ ET Q",
    "0.2 0.4 0.6 rg BT /F1 12 Tf 40 680 Td (Restored) Tj ET",
    "0.1 0.2 0.3 RG 1.5 w 10 100 m 50 100 l 50 140 l S",
  ].join("\n");
  const contentComp = zlibSync(strToU8(contentSrc));
  push("4 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>\nendobj\n");
  push(`5 0 obj\n<< /Length ${contentComp.byteLength} /Filter /FlateDecode >>\nstream\n`);
  push(contentComp);
  push("\nendstream\nendobj\n");
  push("trailer\n<< /Root 1 0 R >>\n%%EOF\n");
  const bytes = new Uint8Array(len);
  let pos = 0;
  for (const part of chunks) { bytes.set(part, pos); pos += part.byteLength; }

  const parsed = readPdf(bytes);
  assert.equal(parsed.pageCount, 1);
  const pg = parsed.pages[0];
  assert.equal(pg.rects.length, 1);
  assert.equal(pg.rects[0].fill, "#336699");
  assert.equal(pg.lines.length, 2);
  assert.equal(pg.lines[0].x1, 10);
  assert.equal(pg.lines[0].x2, 50);
  assert.equal(pg.lines[1].x1, 50);
  assert.equal(pg.lines[1].y2, 792 - 140);
  assert.equal(pg.texts.map(t => t.str).join(""), "KernedRestored");
  assert.equal(pg.texts[0].color, "#cc1a1a");
  assert.equal(pg.texts[2].color, "#336699");
});

test("readDocx and readPptx parse headings, styled runs, tables, page breaks, and slides without WASM", () => {
  const docxBytes = zipSync({
    "[Content_Types].xml": strToU8('<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>'),
    "word/styles.xml": strToU8(
      '<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">' +
      '<w:style w:type="paragraph" w:styleId="H1"><w:name w:val="Heading 1"/></w:style></w:styles>',
    ),
    "word/document.xml": strToU8(
      '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>' +
      '<w:p><w:pPr><w:pStyle w:val="H1"/></w:pPr><w:r><w:t>Architecture Specification</w:t></w:r></w:p>' +
      '<w:p><w:r><w:rPr><w:b/><w:i/></w:rPr><w:t>Zero WASM</w:t></w:r></w:p>' +
      '<w:tbl><w:tr><w:tc><w:p><w:r><w:t>Metric</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>10x</w:t></w:r></w:p></w:tc></w:tr></w:tbl>' +
      '<w:p><w:r><w:br w:type="page"/></w:r></w:p>' +
      '<w:p><w:r><w:t>Second Page Body</w:t></w:r></w:p>' +
      "</w:body></w:document>",
    ),
  });
  const doc = readDocx(docxBytes);
  assert.equal(doc.kind, "docx");
  assert.equal(doc.pages.length, 2);
  assert.equal(doc.pages[0][0].kind, "heading");
  assert.equal(doc.pages[0][0].level, 1);
  assert.equal(doc.pages[0][0].runs[0].text, "Architecture Specification");
  assert.equal(doc.pages[0][1].runs[0].bold, true);
  assert.equal(doc.pages[0][1].runs[0].italic, true);
  assert.deepEqual(doc.pages[0][2], { kind: "table", rows: [["Metric", "10x"]] });
  assert.equal(doc.pages[1][0].runs[0].text, "Second Page Body");

  const pptxBytes = zipSync({
    "[Content_Types].xml": strToU8('<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>'),
    "ppt/presentation.xml": strToU8(
      '<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" ' +
      'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">' +
      '<p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst></p:presentation>',
    ),
    "ppt/_rels/presentation.xml.rels": strToU8(
      '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
      '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>' +
      "</Relationships>",
    ),
    "ppt/slides/slide1.xml": strToU8(
      '<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">' +
      '<p:cSld><p:spTree><p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>' +
      '<p:txBody><a:p><a:r><a:t>Release Deck</a:t></a:r></a:p></p:txBody></p:sp>' +
      '<p:sp><p:txBody><a:p><a:pPr lvl="1"/><a:r><a:t>Fast OOXML preview</a:t></a:r></a:p></p:txBody></p:sp>' +
      "</p:spTree></p:cSld></p:sld>",
    ),
  });
  const ppt = readPptx(pptxBytes);
  assert.equal(ppt.kind, "pptx");
  assert.equal(ppt.slides.length, 1);
  assert.equal(ppt.slides[0].title, "Release Deck");
  assert.equal(ppt.slides[0].blocks[0].text, "Fast OOXML preview");
  assert.equal(ppt.slides[0].blocks[0].level, 1);
});

test("readOpenXml extracts explicit cell styles when styles.xml defines fonts/fills/alignment", () => {
  const main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
  const rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
  const bytes = zipSync({
    "[Content_Types].xml": strToU8('<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>'),
    "_rels/.rels": strToU8(
      `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="r1" Type="${rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>`,
    ),
    "xl/workbook.xml": strToU8(
      `<workbook xmlns="${main}" xmlns:r="${rel}"><sheets><sheet name="KPIs" sheetId="1" r:id="s1"/></sheets></workbook>`,
    ),
    "xl/_rels/workbook.xml.rels": strToU8(
      `<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">` +
      `<Relationship Id="s1" Type="${rel}/worksheet" Target="worksheets/sheet1.xml"/>` +
      `<Relationship Id="st1" Type="${rel}/styles" Target="styles.xml"/></Relationships>`,
    ),
    "xl/styles.xml": strToU8(
      `<styleSheet xmlns="${main}"><fonts><font/><font><b/><i/></font></fonts>` +
      `<fills><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFE8F1FF"/></patternFill></fill></fills>` +
      `<cellXfs><xf numFmtId="0" fontId="0" fillId="0"/><xf numFmtId="0" fontId="1" fillId="1"><alignment horizontal="right"/></xf></cellXfs></styleSheet>`,
    ),
    "xl/worksheets/sheet1.xml": strToU8(
      `<worksheet xmlns="${main}"><sheetData><row r="1"><c r="A1" s="1" t="inlineStr"><is><t>Total</t></is></c></row></sheetData></worksheet>`,
    ),
  });
  const [sheet] = readOpenXml(bytes, 10_000);
  assert.deepEqual(sheet.styles?.["0:0"], { b: 1, i: 1, a: "right", bg: "#E8F1FF" });
});

test("single-pass syntax tokenizer and unified/split diff pairing handle keywords, comments, and line numbers", () => {
  assert.equal(languageFromPath("src/engine.rs"), "rust");
  assert.equal(languageFromPath("src/app.tsx"), "ts");
  assert.equal(languageFromPath("notes.constructor"), "text");
  assert.equal(languageFromPath("io/main.HPP"), "cpp");
  assert.equal(languageFromPath("config.xml"), "xml");
  for (const ext of ["xml", "vue", "svelte"]) {
    const markup = '<tag value="text"><!-- comment --></tag>';
    assert.deepEqual(lineTokens(markup, languageFromPath("a."+ext)), lineTokens(markup, "html"));
  }
  const toks = lineTokens('pub fn compute(val: MyType) -> usize { return 42; } // fast', "rust");
  assert.ok(toks.some(t => t.kind === "kw"));
  assert.ok(toks.some(t => t.kind === "typ"));
  assert.ok(toks.some(t => t.kind === "num"));
  assert.ok(toks.some(t => t.kind === "cmt"));

  const parser = new StreamingDiffParser();
  parser.pushChunk("@@ -10,2 +20,3 @@ fn main()\n const a = 1;\n-const b = 2;\n+const b = 20;\n+const c = 30;\n");
  const [hunk] = parser.finish();
  const split = splitRows(pageBlocks([hunk], reviewLayout([hunk]).split[0], true));
  assert.equal(split.length, 3);
  assert.equal(split[0].left?.oldLine, 10);
  assert.equal(split[0].right?.newLine, 20);
  assert.equal(split[1].left?.text, "const b = 2;");
  assert.equal(split[1].right?.text, "const b = 20;");
  assert.equal(split[2].left, null);
  assert.equal(split[2].right?.text, "const c = 30;");
});

test("split review uses parser coordinates after truncation and pairs only the visible lines", () => {
  const parser = new StreamingDiffParser();
  parser.pushChunk("@@ -5,4 +7,3 @@\n-" + "x".repeat(MAXIMUM_DIFF_LINE_BYTES) + "\n before\n-one\n-two\n+next\n+extra\n");
  const [hunk] = parser.finish();
  const rows = splitRows(pageBlocks([hunk], reviewLayout([hunk]).split[0], true));
  assert.equal(rows.length, 4);
  const page = rows.slice(1, 3);
  assert.deepEqual(page.map(({left,right}) => [left?.oldLine, right?.newLine]), [[6,7],[7,8]]);
  assert.equal(page[1].right, hunk.lines[4]);
  assert.deepEqual(rows.slice(3), [{left:hunk.lines[3],right:hunk.lines[5]}]);
});

test("a replacement crossing a split page aligns both sides across the break", () => {
  const parser = new StreamingDiffParser();
  const changes = prefix => Array.from({ length: 5001 }, (_, n) => prefix + n + "\n").join("");
  parser.pushChunk("@@ -9,5001 +29,5003 @@\n" + changes("-old") + changes("+new") + "+\n+extra\n");
  const [hunk] = parser.finish();
  const layout = reviewLayout([hunk]);
  assert.equal(layout.unified.length, 3);
  const [first, second] = layout.split.map(cursor => Array.from(pageBlocks([hunk], cursor, true)));
  assert.equal(first.length, 1);
  const rows = splitRows(first);
  assert.equal(rows.length, 5000);
  const tail = splitRows(second);
  assert.deepEqual([rows.at(-1),tail[0]].map(({left, right}) => [left.oldLine, right.newLine]), [[5008,5028],[5009,5029]]);
  assert.deepEqual(tail.slice(1), [{left:null,right:hunk.lines.at(-2)}, {left:null,right:hunk.lines.at(-1)}]);
  assert.equal(tail[1].right.text,"");
});

test("split uses parser coordinates, preserves empty sides and never pairs across hunks", () => {
  const parser = new StreamingDiffParser();
  parser.pushChunk("@@ -7,6 +8,5 @@\n-old A\n-old B\n+new A\n shared\n-old C\n+new B\n+new C\n end\n-extra\n@@ -0,0 +1 @@\n+created\n");
  const hunks = parser.finish();
  const rows = splitRows(pageBlocks(hunks, reviewLayout(hunks).split[0], true));
  assert.deepEqual(rows.map(({left, right}) => [left?.text, right?.text]), [
    ["old A","new A"], ["old B",undefined], ["shared","shared"], ["old C","new B"],
    [undefined,"new C"], ["end","end"], ["extra",undefined], [undefined,"created"],
  ]);
});

test("review keeps changes within a hunk together without mounting later hunks", () => {
  const parser = new StreamingDiffParser();
  for (let i = 0; i < 49; i++) {
    parser.pushChunk("@@ -1,8 +1,8 @@\n" + "-old\n+new\n unchanged\n".repeat(4));
  }
  const hunks = parser.finish();
  const layout = reviewLayout(hunks);
  Object.defineProperty(hunks, 48, {get() { assert.fail("read the next hunk"); }});
  for (const split of [false, true]) {
    const pages = split ? layout.split : layout.unified;
    assert.equal(pages.length, 2);
    const blocks = Array.from(pageBlocks(hunks, pages[0], split));
    assert.equal(blocks.at(-1).hunk, hunks[47]);
    assert.equal(blocks.reduce((n, b) => n + b.count, 0), 48 * (split ? 8 : 12));
  }
});

test("last split page skips earlier replacement ranges and earlier source lines", () => {
  const parser = new StreamingDiffParser();
  parser.pushChunk("@@ -1,10000 +1,10000 @@\n" + "-old\n+new\n context\n".repeat(5000));
  const [hunk] = parser.finish();
  const {split:pages} = reviewLayout([hunk]);
  hunk.lines = new Proxy(hunk.lines, {
    get(target, key) {
      if (typeof key === "string" && Number(key) < 14592) assert.fail("read a line preceding the visible page");
      return target[key];
    },
  });
  assert.equal(pages.length, 20);
  const page = splitRows(pageBlocks([hunk], pages.at(-1), true));
  assert.equal(page.length, 272);
  assert.deepEqual(page.map(({left,right}) => [left.oldLine,right.newLine]),
    Array.from({length:272}, (_, i) => [9729 + i,9729 + i]));
});

test("paged review preserves every source coordinate through uneven and empty replacements", () => {
  const parser = new StreamingDiffParser();
  const rows = (kind, n) => (kind + "\n").repeat(n);
  for (const [before,after] of [[0,2], [5001,5000], [3,12010], [10000,1], [4999,0], [1,1]]) {
    parser.pushChunk('@@ -1,'+before+' +1,'+after+' @@\n'+rows('-',before)+rows('+',after));
  }
  const hunks = parser.finish();
  const layout = reviewLayout(hunks);
  const ordered = hunks.flatMap(hunk => hunk.lines);
  for (const split of [false, true]) {
    const cursors = split ? layout.split : layout.unified;
    const visible = cursors.flatMap(cursor => {
      const page = splitRows(pageBlocks(hunks, cursor, split));
      assert(page.length > 0 && page.length <= 5000);
      return page;
    });
    if (split) {
      assert.deepEqual(visible.flatMap(({left}) => left ?? []),ordered.filter(line => line.kind !== "add"));
      assert.deepEqual(visible.flatMap(({right}) => right ?? []),ordered.filter(line => line.kind !== "del"));
    } else assert.deepEqual(visible.map(({left,right}) => left ?? right), ordered);
  }
});

test("jumping past source chunks preserves the same lexer state as painting each row", () => {
  for (const [lang, chunks] of [
    ["ts", ["const x='/*';\n// /*\n", " /* start\n", "only text\n".repeat(64),
      "end */ const text = `first\n", "/* ignored\n", "`;\n"]],
    ["python", ['# """ ignored\nplain = 1\n', '"""hello\n', ' # details\n'.repeat(64), 'end"""\n']],
    ["julia", ["'''doc\n", "ignored\n", "end'''\n"]],
    ["html", ["<a href='<!--'>\n", "<!-- hidden\n", "still hidden\n".repeat(64), "--><p>ok</p>\n"]],
    ["sql", ["select count(*) /* open\n", "close */ -- /* ignored\n"]],
    ["ts", ["/*\n", "x".repeat(1500) + " */\n", "x".repeat(1500) + " /*\n", "end */\n"]],
    ["python", ["x".repeat(1100) + ' = """doc\n', "x".repeat(1200) + '"""\n']],
  ]) {
    const skipped = {}, painted = {};
    for (const chunk of chunks) {
      scanCarry(chunk, lang, skipped);
      for (const line of chunk.match(/[^\n]*\n/g)) lineTokens(line,lang,painted);
      assert.equal(skipped.end,painted.end);
    }
  }
});

test("syntax carry crosses chunks for block comments, multiline strings and markup", () => {
  const state = {};
  lineTokens("/* comment", "ts", state);
  assert.deepEqual(lineTokens("still open", "ts", state), [{kind:"cmt",start:0,end:10}]);
  assert.deepEqual(lineTokens("*/ run()", "ts", state).map(token=>token.kind),["cmt","fn"]);
  lineTokens('"""doc', "python", state);
  assert.deepEqual(lineTokens('more""" # trailing', "python", state).map(token=>token.kind),["str","cmt"]);
  lineTokens("<!--", "html", state);
  assert.deepEqual(lineTokens("--><h1>", "html", state).map(token=>token.kind),["cmt","tag"]);
  assert.equal(lineTokens("SELECT 1 -- query", "sql")[0].kind,"kw");
  assert.equal(languageFromPath("/dev/Dockerfile"),"docker");
  for(const name of ["cfg","tex","exs","hcl","hs","rb","jl","graphql","swift","ps1","php","scala","proto","groovy"]) {
    assert.notEqual(languageFromPath("sample."+name),"text");
  }
});


test("markup highlights structural tokens and leaves ordinary prose alone", () => {
  const prose = "A sentence with class and function, 123.";
  assert.deepEqual(lineTokens(prose, "md"), []);
  assert.deepEqual(lineTokens("# Title", "md"), [{kind:"kw",start:0,end:7}]);
  assert.deepEqual(lineTokens("~~~ts", "md"), [{kind:"cmt",start:0,end:5}]);
  const state = {};
  const line = '<a title="<!--">' + prose + '</a>';
  assert.deepEqual(lineTokens(line, "html", state).map(({kind,start,end}) => [kind,line.slice(start,end)]),
    [["tag","<a"],["str",'"<!--"'],["tag","</a"]]);
  assert.equal(state.end, undefined);
});

test("inner replacements retain complete astral code points at both boundaries", () => {
  assert.deepEqual(innerChange("a🍁b", "a🍂b"), {start:1,end:3});
  assert.deepEqual(innerChange("x𐌀__", "y𐬀__"), {start:0,end:3});
  assert.deepEqual(innerChange("same old", "same "), {start:5,end:8});
  assert.equal(innerChange("unchanged", "unchanged"), undefined);
  assert.equal(innerChange("old", "new"), undefined);
  assert.equal(innerChange("🍁", "🍂"), undefined);
  assert.equal(innerChange("added", ""), undefined);
  const shared = "🍁".repeat(499);
  assert.deepEqual(innerChange(shared + "ab", shared + "cd"), {start:998,end:1000});
  assert.equal(innerChange(shared + "abc", shared + "cd"), undefined);
  assert.deepEqual(innerChange(shared + "cd", shared + "abc"), {start:998,end:1000});
});

test("standalone patches keep metadata between files without consuming line numbers", () => {
  const parser = new StreamingDiffParser({keepMetadata:true});
  parser.pushChunk("--- a/a.ts\n+++ b/a.ts\n@@ -10 +11 @@\n-old\n+new\n--- /dev/null\n+++ b/b.ts\n@@ -0,0 +1 @@\n+line");
  const [headers, first, second] = parser.finish();
  assert.equal(headers.header, "--- a/a.ts");
  assert.equal(headers.lines[0].text,"+++ b/a.ts");
  assert.deepEqual(first.lines.map(({text,kind})=>[text,kind]),
    [["old","del"],["new","add"],["--- /dev/null","meta"],["+++ b/b.ts","meta"]]);
  assert.equal(second.lines[0].newLine,1);
});

test("frontmatter uses the YAML syntax tree, never expanding aliases",async()=>{
  const {frontmatterFields} = await import("../viewers/markdown-document.js");
  assert.deepEqual(await frontmatterFields("owner: 'Jane Doe'\nlabels: &tags\n  - qa\n  - dev\nfound: *tags\nversion: 1.0\nsummary: >-\n  Testing\n  notes"),
    [["owner","Jane Doe"],["labels","- qa\n- dev"],["found","*tags"],["version","1.0"],["summary","Testing notes"]]);
  assert.equal(await frontmatterFields("bad: [open"),undefined);
  assert.equal(await frontmatterFields("- test"),undefined);
  assert.deepEqual(await frontmatterFields("loop: &loop [*loop]"),[["loop","[*loop]"]]);
});
