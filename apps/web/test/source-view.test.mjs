import assert from "node:assert/strict";
import test from "node:test";
import {createSourceSearch,sourcePages} from "../viewers/source-view.js";

test("chunk boundaries preserve CRLF, terminating newlines and the last empty row",()=>{
  assert.deepEqual(sourcePages(""),{starts:[0],lines:1});
  assert.deepEqual(sourcePages("α\r\n".repeat(160)),{starts:[0,480],lines:161});
  assert.deepEqual(sourcePages("x\n".repeat(319)+"y"),{starts:[0,320],lines:320});
  assert.deepEqual(sourcePages("\n".repeat(6000)).starts.at(-1),5920);
});

test("literal find uses original UTF-16 offsets, ignores case and wraps either way",()=>{
  const text = "İ\n.[]{} first .[]{} second .[]{}";
  const find = createSourceSearch(text);
  const first = find.search(".[]{}");
  const second = find.move();
  assert.equal(first.start,2);
  assert.equal(second.start,text.indexOf(".[]{}",3));
  assert.equal(find.move(true).start,first.start);
  assert.equal(find.move(true).start,text.lastIndexOf(".[]{}"));
  assert.equal(find.move().start,first.start);
  assert.equal(find.search("FIRST").start,text.indexOf("first"));
  assert(!find.search("^$"));
  assert(!find.search(""));
});

test("find options handle Unicode word boundaries, invalid patterns and empty matches",()=>{
  const find = createSourceSearch("Unit unit units 代码 α1\nα2\n🔎");
  assert.equal(find.search("unit",{case:true}).start,5);
  assert.equal(find.countLabel,"2");
  assert.equal(find.search("unit",{word:true}).start,0);
  assert.equal(find.countLabel,"2");
  assert(!find.search("代",{word:true}));
  assert.equal(find.search("α\\d",{word:true,re:true}).start,19);
  assert.equal(find.countLabel,"2");
  assert.throws(() => find.search("[",{re:true}),SyntaxError);
  assert(!find.move());
  assert(!find.search("(?=.)",{re:true}));
  assert.equal(find.search("🔎",{re:true}).end,27);
});

test("10,000+ find caches a prefix and steps across it without losing matches",()=>{
  const full = createSourceSearch("test ".repeat(10000));
  full.search("test");
  assert.equal(full.countLabel,"10000");
  const find = createSourceSearch("test ".repeat(10005));
  assert.equal(find.search("test").index,0);
  assert.equal(find.countLabel,"10000+");
  assert.equal(find.move(true).index,10004);
  assert.equal(find.move(true).index,10003);
  for (let i=10002;i>=9998;i--) assert.equal(find.move(true).start,i*5);
  for (let i=9999;i<10005;i++) assert.equal(find.move().start,i*5);
  assert.equal(find.move().index,0);
});
