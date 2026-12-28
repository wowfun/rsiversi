import assert from "node:assert/strict";
import test from "node:test";

import {layoutSession,loadLegacyParser,retainFileNavigator} from "../src/models/preview-layout.ts";
import {fitWidthZoom,orientedSize,quarterTurn,rasterSize,textRuns} from "../viewers/pdf-raster.js";

test("PDF zoom fits very wide pages and preserves anchors on every quarter turn", () => {
  assert.equal(fitWidthZoom(500,50000),0.01);
  assert.equal(fitWidthZoom(900,400),1);
  const page = {width:400,height:550,rotate:90};
  assert.deepEqual(orientedSize(page,0),{width:550,height:400,angle:90});
  assert.deepEqual(orientedSize(page,270),{width:400,height:550,angle:0});
  const point = [0.75,0.25];
  for (const delta of [90,180,270]) {
    assert.deepEqual(quarterTurn(...quarterTurn(...point,delta),-delta),point);
  }
  const result = rasterSize(16000,12000,3);
  assert(result.w * result.h <= 16*1024*1024);
  assert(Math.abs(result.w/result.h - 4/3)<0.001);
  assert.deepEqual(textRuns([
    {x:0,y:20,fontSize:10,str:"Test",w:20},
    {x:21,y:20,fontSize:10,str:"ed"},
    {x:0,y:40,fontSize:12,str:"again"},
  ]).map(run=>run.text),["Tested","again"]);
});

test("files only allocate one worker on first use, ignore late pages and release on last close", t => {
  const workers = [];
  const original = globalThis.Worker;
  t.after(() => {globalThis.Worker = original;});
  globalThis.Worker = class {
    messages = [];
    terminated = false;
    constructor() { workers.push(this); }
    postMessage(message,transfer) { this.messages.push(structuredClone(message,{transfer})); }
    terminate() { this.terminated = true; }
  };
  const closeNavigator = retainFileNavigator();
  assert.equal(workers.length,0);
  const pdf = layoutSession("pdf",()=>assert.fail("closed viewer"));
  const bytes = new Uint8Array([1,2,3]);
  pdf.send({format:"pdf",bytes});
  assert.equal(bytes.byteLength,0);
  const [worker] = workers;
  const [{id}] = worker.messages;
  pdf.close();
  assert.equal(worker.messages[1].format,"close");
  assert(!worker.terminated);
  let disposed = false;
  worker.onmessage({data:{id,bitmap:{close() {disposed = true;}}}});
  assert(disposed);
  let message;
  const sheet = layoutSession("xlsx",result=>message=result);
  sheet.send({format:"xlsx"});
  assert.equal(workers.length,1);
  worker.onmessage({data:{id:worker.messages.at(-1).id,sheets:["Second"]}});
  assert.deepEqual(message.sheets,["Second"]);
  sheet.close();
  assert.equal(worker.messages.at(-1).format, "xlsx", "parsed sheets leave no worker document to close");
  const other = layoutSession("pdf",result=>message=result);
  other.send({format:"pdf"});
  closeNavigator();
  assert(!worker.terminated, "an open PDF survives the last navigator");
  worker.onmessage({data:{id:worker.messages.at(-1).id,index:2}});
  assert.equal(message.index, 2);
  other.close();
  assert(worker.terminated);
});

test("legacy XLS requests share a pending load and only Files retains its result", async t => {
  let requests = 0;
  t.mock.method(globalThis, "fetch", async () => new Response("parser", {status: ++requests === 1 ? 503 : 200}));
  const first = retainFileNavigator(), second = retainFileNavigator();
  const load = () => loadLegacyParser("unavailable");
  await assert.rejects(load(), /unavailable/);
  const blob = await load();
  first();
  assert.equal(await load(), blob);
  assert.equal(requests, 2);
  second();
  const direct = load();
  assert.equal(load(), direct);
  assert.notEqual(await direct, blob);
  assert.equal(requests, 3);
  await load();
  assert.equal(requests, 4);
});
