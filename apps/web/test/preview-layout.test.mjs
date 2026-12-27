import assert from "node:assert/strict";
import test from "node:test";

import {retainPreviewLayout} from "../src/models/preview-layout.ts";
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
  const nav = new AbortController(), file = new AbortController();
  const retain = retainPreviewLayout(nav.signal);
  const open = retainPreviewLayout(file.signal);
  assert.equal(workers.length,0);
  const pdf = open(()=>assert.fail("closed viewer"));
  const bytes = new Uint8Array([1,2,3]);
  pdf.send({format:"pdf",bytes});
  assert.equal(bytes.byteLength,0);
  const [worker] = workers;
  const [{id}] = worker.messages;
  pdf.close();
  file.abort();
  assert.equal(worker.messages[1].format,"close");
  assert(!worker.terminated);
  let disposed = false;
  worker.onmessage({data:{id,bitmap:{close() {disposed = true;}}}});
  assert(disposed);
  let message;
  const sheet = retain(result=>message=result);
  sheet.send({format:"xlsx"});
  assert.equal(workers.length,1);
  worker.onmessage({data:{id:worker.messages.at(-1).id,sheets:["Second"]}});
  assert.deepEqual(message.sheets,["Second"]);
  sheet.close();
  nav.abort();
  assert(worker.terminated);
});
