import test from "node:test";
import assert from "node:assert/strict";
import {DocumentBufferRegistry} from "../src/models/document-editor.ts";
import {decodeEditableUtf8} from "../src/kernel/utf8.ts";
const encode = text => new TextEncoder().encode(text);
const disk = (text,version="v1") => ({bytes:encode(text),version});
const open = (registry,text,path="file",io={}) => registry.open("/work","session",path,"00",disk(text),io);

test("BOM and mixed EOL survive editing, repeated-line deletion, paste, undo and redo", () => {
  const registry = new DocumentBufferRegistry();
  const original = "\ufeffdup\rdup\ndup\r\ndup";
  const file = open(registry,original);
  assert.equal(file.text,"dup\ndup\ndup\ndup");
  file.edit("dup\ndup\ndup",4,8);
  assert.deepEqual(file.encode(),encode("\ufeffdup\rdup\r\ndup"));
  file.undo();
  assert.equal(file.dirty,false);
  assert.deepEqual(file.encode(),encode(original));
  file.undo(true);
  assert.deepEqual(file.encode(),encode("\ufeffdup\rdup\r\ndup"));
  file.edit("dup\n新\n段\ndup",4,7);
  assert.deepEqual(file.encode(),encode("\ufeffdup\r新\n段\r\ndup"));
  assert.throws(()=>decodeEditableUtf8(Uint8Array.of(255)));
  assert.throws(()=>decodeEditableUtf8(Uint8Array.of(0)));
  assert.equal(decodeEditableUtf8(encode("a\r\nb\rc")).defaultEol,"\r\n");
});

test("eight dirty files survive ninth-file refusal, watch eviction and retirement", () => {
  const registry = new DocumentBufferRegistry();
  let watches = 0;
  const files = {observeEntry() {watches++; return {active:true,ready:Promise.resolve("v1"),stop(){watches--;}};}};
  for (let i=0;i<8;i++) {
    const buffer = open(registry,"a",String(i),files);
    const leave = buffer.subscribe(()=>{});
    buffer.edit("b",0,1);
    leave();
  }
  assert.equal(watches,8);
  assert.throws(()=>open(registry,"a","ninth"), /editLimit/);
  registry.retire("session");
  assert.equal(watches,0);
  assert.equal(registry.dirty.length,8);
  assert.ok(registry.dirty.every(file=>file.retired && file.text==="b"));
});

test("undo during a save cannot free a ninth dirty slot before the write settles",async () => {
  const registry = new DocumentBufferRegistry();
  const file = open(registry,"a","p",{async writeFile() {return {version:"v2"};}});
  for (let i=0;i<7;i++) open(registry,"a",String(i)).edit("b",0,1);
  file.edit("b",0,1);
  const written = file.save(()=>assert.fail());
  file.undo();
  assert.equal(file.text,"a");
  assert.throws(()=>open(registry,"a","ninth"),/editLimit/);
  assert.equal(await written,false);
  assert.equal(registry.dirty.length,8);
  file.undo(true);
  assert.equal(registry.dirty.length,7);
  assert.ok(open(registry,"a","ninth"));
});

test("a save never clears typing after dispatch, even across an atomic same-byte retry",async () => {
  const versions = [];
  let release;
  const registry = new DocumentBufferRegistry();
  const file = open(registry,"a","p",{
    async writeFile(path,bytes,{expectedVersion}) {
      versions.push(expectedVersion);
      if (expectedVersion === "v1") throw {detail:{code:"version_mismatch"}};
      assert.deepEqual(bytes,encode("b"));
      return new Promise(resolve => {release=()=>resolve({version:"v3"});});
    },
    async readComplete() {return disk("a","v2");},
  });
  file.edit("b",0,1);
  const result = file.save(()=>assert.fail("unchanged bytes"));
  await new Promise(resolve=>setImmediate(resolve));
  file.edit("bc",1,1);
  release();
  assert.equal(await result,false);
  assert.ok(file.dirty);
  assert.deepEqual(versions,["v1","v2"]);
  file.undo();
  assert.equal(file.dirty,false);
});
test("undo trims only the oldest patches and typing after undo replaces redo",()=>{
  const file = open(new DocumentBufferRegistry(),"");
  const block = "x".repeat(1<<20);
  for (let i=0;i<4;i++) file.edit(file.text + block,file.text.length,file.text.length);
  assert.ok(file.historySize <= 8<<20);
  for (let i=0;i<3;i++) file.undo();
  assert.equal(file.text,block);
  assert.equal(file.undo(),undefined);
  file.edit("y"+block,0,0);
  assert.equal(file.undo(true),undefined);
  assert.equal(file.undo(),0);
  assert.equal(file.text,block);
});

test("history is bounded and a rejected paste retains prior edits",()=>{
  const registry = new DocumentBufferRegistry();
  const file = open(registry,"a");
  const huge = "x".repeat(5*1024*1024);
  file.edit("aa",1,1);
  file.edit(huge,0,2);
  assert.equal(file.historySize,0);
  assert.equal(file.undo(),undefined);
  assert.equal(file.encode().length,huge.length);
  assert.throws(()=>file.edit(huge.repeat(7),0,huge.length), /editTooLarge/);
  assert.equal(file.text,huge);
});

for (const length of [96*1024,16*1024*1024]) test(`typing during a ${length}-byte write keeps the new revision and reopens one watch`,async()=>{
  const registry=new DocumentBufferRegistry();
  let release,watches=0,version="v1";
  const file=open(registry,"","p",{
    observeEntry() {
      watches++;
      return {active:true,ready:Promise.resolve(version),stop(){watches--;}};
    },
    writeFile(_,bytes) {
      assert.equal(bytes.length,length);
      return new Promise(resolve=>{release=()=>resolve({version:version="v2"});});
    },
  });
  file.subscribe(()=>{});
  const text="x".repeat(length);
  file.edit(text,0,0);
  const pending=file.save(()=>assert.fail());
  file.edit("y"+text.slice(1),0,1);
  release();
  assert.equal(await pending,false);
  assert.equal(watches,1);
  assert.equal(file.changed,false);
  assert(file.dirty);
  assert.equal(file.text[0],"y");
  file.undo();
  assert(!file.dirty);
});
test("under memory pressure only unmounted clean documents are evicted",()=>{
  const registry=new DocumentBufferRegistry();
  const clean=open(registry,"a".repeat(8*1024*1024),"clean");
  const dirty=open(registry,"b","dirty");
  dirty.edit("c",0,1);
  const large=open(registry,"z".repeat(15*1024*1024),"large");
  assert.equal(registry.get(clean.key),undefined);
  assert.equal(registry.get(dirty.key),dirty);
  assert.equal(registry.get(large.key),large);
  assert(registry.bytes<=64*1024*1024);
});

test("a clean open editor can shed history under pressure without losing text", () => {
  const registry = new DocumentBufferRegistry();
  const clean = open(registry,"a".repeat(6<<20),"open",{
    observeEntry() { return {active:false}; }
  });
  clean.subscribe(()=>{});
  clean.edit("b".repeat(1<<20)+clean.text.slice(1<<20),0,1<<20);
  clean.undo();
  assert.ok(clean.historySize > 0);
  const large = open(registry,"c".repeat(15<<20),"large");
  assert.equal(registry.get(clean.key),clean);
  assert.equal(clean.historySize,0);
  assert.equal(clean.text,"a".repeat(6<<20));
  assert.equal(registry.get(large.key),large);
  assert.ok(registry.bytes <= 64<<20);
});

test("input methods may replace text on either side of the recorded selection", () => {
  const registry = new DocumentBufferRegistry();
  const file = open(registry,"a\rbcd\r\n😃");
  file.edit("a\n汉\n😃",3,4);
  assert.deepEqual(file.encode(),encode("a\r汉\r\n😃"));
  file.undo();
  assert.deepEqual(file.encode(),encode("a\rbcd\r\n😃"));
});
