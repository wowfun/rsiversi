import assert from "node:assert/strict";
import test from "node:test";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { FILES_API, workspaceFiles } from "../src/models/workspace-files.ts";

test("workspace mutations address rsi-session-files/15 and never replay delete on outcome_unknown", async () => {
  assert.equal(FILES_API, "rsi-session-files/15");

  const calls = [];
  let watchHandlers = null;
  let unsubscribed = false;

  const fakeMux = {
    subscribe(path, payload, handlers) {
      calls.push({ kind: "subscribe", path, payload });
      watchHandlers = handlers;
      return () => {
        unsubscribed = true;
      };
    },
    async call(path, payload) {
      calls.push({ kind: "call", path, payload });
      if (path === `/api/v2/${FILES_API}/files/create/2/mutation`) {
        return {
          target: payload.target,
          body: { path: payload.input.path, kind: payload.input.kind, version: "v1", bytes: 5 },
        };
      }
      if (path === `/api/v2/${FILES_API}/files/write/2/mutation`) {
        return {
          target: payload.target,
          body: { path: payload.input.path, kind: "file", version: "v2", bytes: 7 },
        };
      }
      if (path === `/api/v2/${FILES_API}/files/rename/2/mutation`) {
        return {
          target: payload.target,
          body: { from: payload.input.from, to: payload.input.to, kind: "file", version: "v2" },
        };
      }
      if (path === `/api/v2/${FILES_API}/files/delete/2/mutation`) {
        throw new MuxCallError("outcome_unknown", "transport lost before delete receipt");
      }
      return {};
    },
  };

  const files = workspaceFiles(fakeMux, "sess_files");

  const created = await files.createEntry("notes.txt", "file", {
    contentBytes: new TextEncoder().encode("hello"),
    createParents: true,
  });
  assert.equal(created?.version, "v1");

  const written = await files.writeFile("notes.txt", new TextEncoder().encode("updated"), {
    expectedVersion: "v1",
  });
  assert.equal(written?.version, "v2");

  const renamed = await files.renameEntry("notes.txt", "notes-2.txt");
  assert.equal(renamed?.to, "notes-2.txt");

  await assert.rejects(files.deleteEntry("notes-2.txt"), {kind: "outcome_unknown"});
  assert.equal(
    calls.filter(c => c.path === `/api/v2/${FILES_API}/files/delete/2/mutation`).length,
    1,
  );

  let changes = 0;
  const observation = files.observeEntry("docs", () => changes++);
  assert.equal(calls.at(-1).path, `/api/v2/${FILES_API}/files/watch/2/stream`);
  assert.deepEqual(calls.at(-1).payload.input, {path:"docs", scope:"entry"});
  watchHandlers.onItem({type:"ready", path:"docs", version:null});
  await observation.ready;
  assert.equal(observation.active, true);
  assert.equal(changes, 0);
  watchHandlers.onItem({type:"changes", events:[{path:"docs", kind:"changed", version:null}], rescan_required:false});
  watchHandlers.onItem({type:"changes", events:[], rescan_required:true});
  assert.equal(changes, 2);
  assert(calls.every(call => call.payload.target === "sess_files"));
  observation.stop();
  assert.equal(observation.active, false);
  assert.equal(unsubscribed, true);
});

test("an unsupported, ended or cancelled watch releases the initial read", async () => {
  let handlers;
  const files = workspaceFiles({
    subscribe(_path, _input, h) {
      handlers = h;
      return () => {};
    },
  }, "sess_files");
  for (const end of ["onError", "onEnd", "stop"]) {
    let lost = false;
    const observation = files.observeEntry("", () => assert.fail("unexpected invalidation"), () => { lost = true; });
    if (end === "stop") observation.stop();
    else handlers[end]();
    await observation.ready;
    assert.equal(observation.active, false);
    assert.equal(lost, end !== "stop");
  }
});

test("workspace changes reject mismatched receipts without a second dispatch", async () => {
  const calls = [];
  const target = "sess_files";
  const files = workspaceFiles({
    async call(route, {input}) {
      calls.push(input);
      if (route.includes("/create/")) return {target:"another",body:{path:input.path,kind:"file",bytes:0,version:"v1"}};
      if (route.includes("/write/")) return {target,body:{path:input.path,kind:"file",bytes:3,version:"v2"}};
      if (route.includes("/rename/")) return {target,body:{from:input.from,to:"other",kind:"file",version:"v3"}};
      return {target,body:{path:"other"}};
    },
  }, target);
  await assert.rejects(files.createEntry("one", "file"), {kind:"outcome_unknown"});
  const bytes = new Uint8Array(128 * 1024).fill(42);
  await assert.rejects(files.writeFile("one", bytes), {kind:"outcome_unknown"});
  assert.equal(calls[1].content_base64, Buffer.from(bytes).toString("base64"));
  await assert.rejects(files.renameEntry("one", "two"), {kind:"outcome_unknown"});
  await assert.rejects(files.deleteEntry("one"), {kind:"outcome_unknown"});
  assert.equal(calls.length,4);
});

test("a definite rejection reaches only the file action that sent it", async () => {
  const failure = new MuxCallError("domain", "A file already exists", {code:"already_exists"});
  const files = workspaceFiles({call: async () => { throw failure; }}, "sess_files");
  await assert.rejects(files.createEntry("exists", "directory"), error => error === failure);
});

test("start display reads beside Ready and stop reconciling after two rereads", async () => {
  for (const kind of ["body","document"]) {
    for (const [versions, count, changing] of [
      [["a"],1,false], [["a","b"],2,false], [["a","b","c"],3,false], [["a","b","c","d"],3,true],
    ]) {
      let reads = 0;
      let watch;
      const files = workspaceFiles({
        subscribe(_path, _input, handlers) { watch=handlers; return () => {}; },
        async callRaw(path,payload) {
          assert.equal(path,"/api/v2/"+FILES_API+"/files/"+(kind==="document"?"document/3":"workspace-body/2")+"/read");
          assert.deepEqual(payload,{target:"id",input:"ff"});
          const mime = kind === "body" ? "application/octet-stream" : "text/plain";
          return {jsonText:JSON.stringify({mime,version:versions[reads++]}), binaryBytes:Uint8Array.of(reads)};
        },
      },"id");
      const opening=files.observeEntry("key",()=>{});
      const pending=files.readDisplay("ff",kind,new AbortController().signal,opening);
      assert.equal(reads,1);
      watch.onItem({type:"ready",path:"key",version:versions.at(-1)});
      const reply = await pending;
      assert.equal(reads,count);
      assert.equal(reply.changing,changing);
      assert.equal(reply.bytes[0],count);
      watch.onItem({type:"changes",events:[],rescan_required:true});
      await files.readDisplay("ff",kind,new AbortController().signal);
      assert.equal(reads,count+1);
    }
  }
});

test("a lost observation neither repeats a read nor stalls an image", async () => {
  for (const kind of ["image","document"]) {
    let reads=0, watch;
    const files=workspaceFiles({
      subscribe(_path, _input, handlers) { watch=handlers; return () => {}; },
      async callRaw() {
        reads++;
        return {jsonText:JSON.stringify(kind==="image"?"image/png":{mime:"text/plain",version:"old"}),
          binaryBytes:Uint8Array.of(1)};
      },
    },"id");
    const opening=files.observeEntry("file",()=>{});
    const pending=files.readDisplay("ff",kind,new AbortController().signal,opening);
    assert.equal(reads,kind==="image" ? 0 : 1);
    watch.onItem({type:"ready",path:"file",version:"new"});
    watch.onEnd();
    const reply = await pending;
    assert.equal(reads,1);
    assert(!reply.changing);
  }
});
