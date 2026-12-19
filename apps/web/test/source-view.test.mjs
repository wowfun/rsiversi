import assert from "node:assert/strict";
import test from "node:test";
import {findLiteral,sourcePages} from "../viewers/source-view.js";

test("chunk boundaries preserve CRLF, terminating newlines and the last empty row",()=>{
  assert.deepEqual(sourcePages(""),{starts:[0],lines:1});
  assert.deepEqual(sourcePages("α\r\n".repeat(160)),{starts:[0,480],lines:161});
  assert.deepEqual(sourcePages("x\n".repeat(319)+"y"),{starts:[0,320],lines:320});
  assert.deepEqual(sourcePages("\n".repeat(6000)).starts.at(-1),5920);
});

test("literal find uses original UTF-16 offsets, ignores case and wraps either way",()=>{
  const text = "İ\n.[]{} first .[]{} second .[]{}";
  const first = findLiteral(text, ".[]{}");
  const second = findLiteral(text, ".[]{}",first.index + first[0].length);
  assert.equal(first.index,2);
  assert.equal(second.index,text.indexOf(".[]{}",3));
  assert.equal(findLiteral(text,"FIRST").index,text.indexOf("first"));
  assert.equal(findLiteral(text,".[]{}",second.index,true).index,first.index);
  assert.equal(findLiteral(text,".[]{}",first.index,true).index,text.lastIndexOf(".[]{}"));
  assert.equal(findLiteral(text,".[]{}",text.length).index,first.index);
  assert(!findLiteral(text,"^$"));
  assert(!findLiteral(text,""));
});
