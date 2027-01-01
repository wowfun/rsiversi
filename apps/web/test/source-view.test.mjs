import assert from "node:assert/strict";
import test from "node:test";
import {createSourceSearch,sourcePages} from "../viewers/source-view.js";

test("chunk boundaries preserve CRLF, terminating newlines and the last empty row",()=>{
  assert.deepEqual(sourcePages(""),{starts:[0],lines:1,widest:0,pageLines:64});
  assert.deepEqual(sourcePages("α\r\n".repeat(64)),{starts:[0,192],lines:65,widest:0,pageLines:64});
  const crlf = "short\r\n".repeat(64)+"longer\n"+"z\r\n".repeat(127);
  assert.equal(sourcePages(crlf).widest,1);
  assert.deepEqual(sourcePages("x\n".repeat(127)+"y"),{starts:[0,128],lines:128,widest:0,pageLines:64});
  assert.deepEqual(sourcePages("\n".repeat(6000)).starts.at(-1),5952);
});

test("tall sources group whole pages and keep the widest monospace page available",()=>{
  const lines = 65536;
  const left = "a\n".repeat(25000);
  const wide = "W".repeat(500)+"\n";
  const right = "b\n".repeat(lines-25003);
  const text = left+wide+right+"界".repeat(700)+"\nlast";
  const pages = sourcePages(text);
  assert.equal(pages.lines,lines);
  assert(pages.pageLines > 64);
  assert.equal(pages.starts[pages.widest],left.length - 2 * (25000 % pages.pageLines));
  assert.equal(text.slice(pages.starts.at(-1)),"b\n".repeat(pages.pageLines-2)+"界".repeat(700)+"\nlast");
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

test("wrapping between known matches skips an already exhausted suffix",t=>{
  const text = "value ".repeat(10001) + "unmatched remainder";
  const find = createSourceSearch(text);
  const first = find.search("value");
  const last = find.move(true);
  assert.equal(last.index,10000);
  const scan = t.mock.method(RegExp.prototype,"exec");
  const wrapped = [find.move(),find.move(true)];
  scan.mock.restore();
  assert.deepEqual(wrapped,[first,last]);
  assert(!scan.mock.calls.some(call=>call.arguments[0] === text));
});

test("long literal and regex walks keep exact non-overlapping UTF-16 offsets across both cache edges",()=>{
  const text = "🔎x x xxβ ".repeat(7309);
  const find = createSourceSearch(text);
  for (const [query, re, pattern] of [["x", false, /x/giu], ["(?=🔎)|x+", true, /x+/giu]]) {
    const matches = [...text.matchAll(pattern)];
    const check = (match, index) => {
      const hit = matches[index];
      assert.deepEqual(match, {index,start:hit.index,end:hit.index+hit[0].length});
    };
    check(find.search(query,{re}),0);
    assert.equal(find.countLabel,"10000+");
    const last = matches.length - 1;
    check(find.move(true),last);
    check(find.move(),0);
    check(find.move(true),last);
    for (let index=last-1; index>=0; index--) check(find.move(true),index);
    for (let index=1; index<=last; index++) check(find.move(),index);
    check(find.move(),0);
    check(find.move(),1);
    assert.equal(find.countLabel,"10000+");
  }
  assert.equal(find.search("missing"),undefined);
  assert.equal(find.move(true),undefined);
});
