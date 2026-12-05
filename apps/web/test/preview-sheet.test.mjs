import assert from "node:assert/strict";
import test from "node:test";
import { strToU8, zipSync } from "fflate";
import { utils, write } from "xlsx/xlsx.mjs";

let result;
globalThis.self = {postMessage(message) { result = message; }};
await import("../viewers/preview-sheet.js");
function decode(format, bytes) {
  self.onmessage({data:{format, bytes}});
  return result;
}

test("delimited cells preserve quoted lines, literal numbers and empty fields", () => {
  const text = 'SKU,Note,Value\n0007,"one\n""two""",=2+2\n,,';
  assert.deepEqual(decode("csv", strToU8(text)).sheets[0].rows,
    [["SKU","Note","Value"], ["0007",'one\n"two"',"=2+2"], ["","",""]]);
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
      {text:"",formula:'=""'},{text:"FALSE",formula:"=TRUE()"}]], height:1, columns:6}]);
  parts["data/grid.xml"] = strToU8(source.replace('r="D1"', 'r="D90000"'));
  assert.deepEqual(decode("xlsx", zipSync(parts)), {error:"large"});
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
      [{name:"库存", rows:[["货号","价格"],["0007",{text:"1.20",formula:"=1+2"}]], height:2, columns:2}]);
  }
  assert.deepEqual(decode("xls", strToU8("Item,Amount")), {error:"invalid"});
});
