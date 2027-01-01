import test from "node:test";
import assert from "node:assert/strict";
import {packDocument} from "../src/plugins/document-preview.ts";
import {relativeAsset,workspacePathText} from "../src/features/files/file-path.ts";

const utf8 = new TextEncoder();
const doc = "手册/intro.md";
const prepare = (source,read,signal = new AbortController().signal) =>
  packDocument(null,"markdown",doc,utf8.encode(source),read,signal).markdown?.prepare;
const pack = async (...args) => (await prepare(...args)?.().promise)?.assets;

test("source needs no image reads and only the active rendered revision can resolve them",async()=>{
  const seen = [];
  const first = new AbortController();
  const read = async (path,image) => {
    assert.equal(image,true);
    seen.push(workspacePathText(path));
    return {mime:"image/png",bytes:Uint8Array.of(0)};
  };
  const stale = prepare("![old](old.png)",read,first.signal);
  assert.equal(typeof stale,"function");
  assert.deepEqual(seen,[]);
  first.abort();
  await assert.rejects(stale().promise,{name:"AbortError"});
  await pack("![new](new.png)",read);
  assert.deepEqual(seen,["手册/new.png"]);
  assert.equal(prepare("Ready! No images!",read),undefined);
});

test("HTML without attribute assignments needs only the viewer to decode it", t => {
  const bytes = utf8.encode("<html><body><p>说明</p><script>run()</script></body></html>");
  const decoder = t.mock.method(TextDecoder.prototype, "decode");
  assert.deepEqual(packDocument(null,"html","report.html",bytes,assert.fail,t.signal),{});
  assert.equal(decoder.mock.callCount(),0);
});

test("HTML without link candidates needs neither a dependency parser nor a port", ({signal}) => {
  for (const source of [
    "<p>Report</p>",
    '<script>window.title = "Ready"</script>',
    '<a href="card.html">Link</a>',
    '<script>window.title = "Ready"</script><a href="card.html">Link</a>',
    '<img src="card.png"><script>window.title = "Ready"</script>',
    '<a href="about.html">About</a><link rel="stylesheet">',
    '<link rel="stylesheet"><img src="card.png">',
    '<script data-nosrc="hidden.js">document.title = "Ready"</script>',
  ]) {
    const packed = packDocument(null,"html","intro.html",utf8.encode(source),assert.fail,signal);
    assert.deepEqual(packed,{});
  }
});

test("a byte-only document cannot resolve text asset references", async () => {
  const calls = [];
  const packed = packDocument(null,"markdown",null,utf8.encode("![a](photo.png)"),
    path => calls.push(path),new AbortController().signal);
  assert.deepEqual(calls,[]);
  assert.deepEqual(packed,{});
});

test("preview links resolve once within the document's workspace",()=>{
  assert.equal(relativeAsset(doc,"../charts/图%201.png?v=2#end"),"charts/图 1.png");
  assert.equal(relativeAsset(doc,"./%252E.png"),"手册/%2E.png");
  for (const ref of ["%","/etc/p.png","//cdn/x","http:x","C:\\p","%2Fetc","%00","../%2e%2e/x","data:a","\\\\host/x","#a"]) {
    assert.equal(relativeAsset(doc,ref),undefined,ref);
  }
});

test("only declared images are read, once per path, with no fallback from the confined image endpoint",async()=>{
  const seen = [];
  const contents = [
    "![test](../a.png?different) ![two](../a.png)", "![bad](missing.png)", "![bad](missing.png)",
    "![outside](../../file.png)", "![remote](https://example.org/a.png)", "`![code](not.png)`",
    "```","![code](not.png)","```",
  ].join("\n");
  const assets = await pack(contents, async (path,image)=>{
    seen.push(workspacePathText(path));
    assert.equal(image,true);
    if (seen.length > 1) throw new Error("missing");
    return {mime:"image/png",bytes:Uint8Array.of(4,5,6)};
  });
  assert.deepEqual(seen,["a.png","手册/missing.png"]);
  assert.equal(assets.size,2);
  assert.equal(assets.get("../a.png"),assets.get("../a.png?different"));
  assert.equal(assets.get("../a.png").data.size,3);
  assert.equal(await pack("no diagrams",assert.fail),undefined);
});

test("many missing siblings cannot issue unlimited reads and cancellation stops collection",async()=>{
  let reads=0;
  const many = Array.from({length:100},(_,i)=>"![x]("+i+".png)").join("\n");
  await pack(many,()=>{reads++; throw Error("missing");});
  assert.equal(reads,64);
  const active = new AbortController();
  await assert.rejects(pack(many,()=>{active.abort(); throw Error();},active.signal),{name:"AbortError"});
});

test("asset resolution uses the rendered Markdown tree, excluding metadata and fenced content",async()=>{
  const reads = [];
  const source = [
    "---","hidden: '![meta](unseen.png)'","---","",
    "![display][ref]","","> ![chart](a(b).png)","",
    "~~~md","![code](unused.png)","~~~","",
    '[ref]: /not-allowed.png', "![alt][chart]", "", '[chart]: view.png "diagram"',
  ].join("\n");
  await pack(source,path=>{ reads.push(workspacePathText(path)); throw Error("missing"); });
  assert.deepEqual(reads,["手册/a(b).png","手册/view.png"]);
});
