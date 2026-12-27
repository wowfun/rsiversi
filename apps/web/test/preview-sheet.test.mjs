import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { strToU8, zipSync } from "fflate";
import { utils, write } from "xlsx/xlsx.mjs";

import { readOpenXml } from "../viewers/openxml-sheet.js";
import { readDelimited } from "../viewers/delimited-sheet.js";
import { MAX_SHEET_CELLS } from "../viewers/workbook-layout.js";

let result;
globalThis.self = {postMessage(message) { result = message; }};
await import("../viewers/preview-xls.js");
const xls = self.onmessage;
function decode(format, bytes) {
  if (format === "xlsx") return { sheets: readOpenXml(bytes, MAX_SHEET_CELLS) };
  if (format === "csv" || format === "tsv") {
    try { return { sheets: readDelimited(bytes, format, MAX_SHEET_CELLS) }; }
    catch (error) { return { error: error instanceof Error ? error.message : "invalid" }; }
  }
  xls({data:{format, bytes}});
  return result;
}

test("delimited cells preserve quoted lines, literal numbers and empty fields", () => {
  const text = 'SKU,Note,Value\n0007,"one\n""two""",=2+2\n,,';
  assert.deepEqual(decode("csv", strToU8(text)).sheets[0].rows,
    [["SKU","Note","Value"], ["0007",'one\n"two"',"=2+2"], ["","",""]]);
  assert.deepEqual(decode("csv", strToU8('"CSV_ROUND_0, North",Amount\nSummary,420\n')).sheets[0].rows,
    [["CSV_ROUND_0, North", "Amount"], ["Summary", "420"], [""]]);
  const utf16 = Buffer.from("\ufeff编号\t金额\n0007\t=2+2", "utf16le").swap16();
  assert.deepEqual(decode("tsv", utf16).sheets[0].rows, [["编号","金额"],["0007","=2+2"]]);
  assert.deepEqual(decode("csv", Uint8Array.of(255)), {error:"encoding"});
  assert.deepEqual(decode("csv", strToU8('"unfinished')), {error:"invalid"});
  assert.deepEqual(decode("csv", strToU8("a,b\n".repeat(125_001))), {error:"large"});
});

test("Open XML resolves namespaced relationships, relocated parts and CDATA", () => {
  const main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
  const doc = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
  const rels = (...rows) => strToU8('<p:Relationships xmlns:p="http://schemas.openxmlformats.org/package/2006/relationships">' +
    rows.map(([id, kind, target]) => '<p:Relationship Id="' + id + '" Type="' + doc + '/' + kind + '" Target="' + target + '"/>').join("") +
    '</p:Relationships>');
  const source = '<worksheet xmlns="' + main + '"><sheetData><row r="1">' +
    '<c r="A1" t="inlineStr"><is><r><t><![CDATA[值<&]]></t></r><rPh><t>excluded</t></rPh></is></c>' +
    '<c r="B1" s="1"><v>3.5</v></c><c r="C1"><f>1+2</f><v>57</v></c><c r="D1"><f>SUM(B1:C1)</f></c>' +
    '<c r="E1" t="str"><f>""</f><v></v></c><c r="F1" t="b"><f>TRUE()</f><v>0</v></c>' +
    '</row></sheetData></worksheet>';
  const parts = {
    "[Content_Types].xml": strToU8('<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>'),
    "_rels/.rels": rels(["r1","officeDocument","meta/book.xml"]),
    "meta/book.xml": strToU8('<workbook xmlns="' + main + '" xmlns:rel="' + doc + '"><sheets><sheet name="统计" sheetId="1" rel:id="s1"/></sheets></workbook>'),
    "meta/_rels/book.xml.rels": rels(["s1","worksheet","../data/./grid.xml"],["f1","styles","formats.xml"]),
    "meta/formats.xml": strToU8('<styleSheet xmlns="' + main + '"><cellXfs><xf numFmtId="0"/><xf numFmtId="2"/></cellXfs></styleSheet>'),
    "data/grid.xml": Buffer.from(source, "utf16le"),
  };
  assert.deepEqual(decode("xlsx", zipSync(parts)).sheets,
    [{name:"统计", rows:[["值<&","3.50",{text:"57",formula:"=1+2"},"=SUM(B1:C1)",
      {text:"",formula:'=""'},{text:"FALSE",formula:"=TRUE()"}]], height:1, columns:6, hasFormulas:true}]);
  const varied = '<worksheet xmlns="' + main + '" xmlns:s="' + main + '" xmlns:e="urn:extension">' +
    '<sheetData><row r="1"><c t="inlineStr"><is><t>One</t  ></is></c>' +
    '<c t="inlineStr"><is><e:t>Skip</e:t><s:t>Two</s:t></is></c>' +
    '<c><v>3</v ></c><s:c><s:v>4</s:v></s:c><c><f>C1+D1</f></c></row></sheetData></worksheet>';
  parts["data/grid.xml"] = strToU8(varied);
  const [mixed] = decode("xlsx", zipSync(parts)).sheets;
  assert.deepEqual(mixed.rows, [["One", "Two", "3", "4", "=C1+D1"]]);
  assert.equal(mixed.hasFormulas, true);
  parts["data/grid.xml"] = strToU8(source.replace('<sheetData>',
    '<cols><col min="3" max="4" hidden="1"/><col min="2" max="3" hidden="true"/>' +
    '<col min="6" max="16384" hidden="1"/></cols><sheetData>').replace('</sheetData>',
    '<row r="2" hidden="1"><c r="A2" t="inlineStr"><is><t>Hidden</t></is></c></row></sheetData>'));
  const hidden = decode("xlsx", zipSync(parts)).sheets[0];
  assert.deepEqual(hidden.columnJumps, [[1,3],[2,4]]);
  assert.deepEqual(hidden.rowJumps, [[1,1]]);
  assert.deepEqual(Object.keys(hidden.rows[0]), ["0","4"]);
  assert.equal(hidden.rows[1], undefined);
  parts["data/grid.xml"] = strToU8(source.replace('r="D1"', 'r="D90000"'));
  assert.throws(() => decode("xlsx", zipSync(parts)), /large/);
});

test("binary Excel preserves display formats and visible worksheet order", () => {
  const book = utils.book_new();
  const sheet = utils.aoa_to_sheet([["货号", "价格"], ["0007", 1.2]]);
  sheet.B2.z = "0.00";
  sheet.B2.f = "1+2";
  // BIFF8 writers take a length-prefixed token stream for 1+2.
  sheet.B2.bf = [7, 0, 0x1e, 1, 0, 0x1e, 2, 0, 0x03];
  utils.book_append_sheet(book, sheet, "库存");
  utils.book_append_sheet(book, utils.aoa_to_sheet([["内部"]]), "Hidden");
  utils.book_set_sheet_visibility(book, "Hidden", 1);
  for (const format of ["xls","xlsx"]) {
    const bytes = write(book, {bookType:format, type:"buffer", bookSST:true});
    assert.deepEqual(decode(format, bytes).sheets,
      [{name:"库存", rows:[["货号","价格"],["0007",{text:"1.20",formula:"=1+2"}]], height:2, columns:2, hasFormulas:true}]);
  }
  sheet["!cols"] = [{hidden:true}];
  for (const format of ["xls","xlsx"]) {
    const [visible] = decode(format, write(book, {bookType:format, type:"buffer"})).sheets;
    assert.deepEqual(visible.columnJumps, [[0,1]]);
    assert.equal(visible.rows[1][0], undefined);
    assert.deepEqual(visible.rows[1][1], {text:"1.20",formula:"=1+2"});
  }
  assert.deepEqual(decode("xls", strToU8("Item,Amount")), {error:"invalid"});
});

test("BIFF8 worker omits hidden row and column records from its response", () => {
  const bytes = readFileSync(new URL("./fixtures/hidden-dimensions.xls", import.meta.url));
  const [sheet] = decode("xls", bytes).sheets;
  assert.deepEqual(sheet.rowJumps, [[0,1],[1,2]]);
  assert.deepEqual(sheet.columnJumps, [[1,2]]);
  assert.deepEqual(Object.keys(sheet.rows), ["1","3","4"]);
  assert.deepEqual(Object.keys(sheet.rows[1]), ["0","3"]);
  assert.equal(sheet.rows[3][3], "4D");
});

test("both workbook readers preserve explicit visible widths and merged ranges across hidden columns", () => {
  const book = utils.book_new();
  const sheet = utils.aoa_to_sheet([["Banner",null,null,"Date"],["Name","Internal","Owner","Day"]]);
  sheet["!cols"] = [{wch:28},{hidden:true},{wch:12}];
  sheet["!merges"] = [utils.decode_range("A1:C1")];
  utils.book_append_sheet(book,sheet,"Visible");
  for (const format of ["xlsx","xls"]) {
    const [display] = decode(format,write(book,{bookType:format,type:"buffer"})).sheets;
    assert.deepEqual(display.merges,[{row:0,col:0,rows:1,cols:2}]);
    assert(display.widths[0] > display.widths[1]);
    assert.equal(display.widths[2],0);
    assert.equal(display.rows[1][1],undefined);
  }
});
