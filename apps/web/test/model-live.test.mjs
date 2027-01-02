import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import test from "node:test";
import {decodeBase64Strict} from "../src/kernel/base64.ts";
import {WorkbenchController} from "../src/models/session-store.ts";
import {
  LiveTurnReconciler,
  ModelLiveDecoder,
  decodeSettledAttempt,
} from "../src/models/model-live.ts";

test("the transcript hands off each live reply only when its own settlement arrives", async () => {
  const attempt = JSON.parse(await readFile(new URL("../../../crates/rsi-agent/session-protocol/tests/fixtures/model-attempt-v2.json", import.meta.url)));
  const settled = (seq, effect_id, purpose, value = attempt) => ({
    seq, type:"model_attempt_settled", turn_id:"t", effect_id, purpose, attempt:value,
  });
  let live, observe;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, _, handlers) {
      if (path.includes("/session/surface-observe/")) live = observe = handlers.onItem;
      return () => {};
    },
    async call(path) {
      if (!path.includes("/session/conversation-history/")) return {body:[]};
      return {target:"s",body:{durable_seq:2,durable_control_seq:0,running:false,
        last_settled_seq:2,
        entries:[{role:"assistant",turn_id:"t",effect_id:"reply",fact_seq:2,text:"界🦀"}]}};
    },
  });
  await controller.selectSession("s");
  const state = controller.store.getSnapshot;
  assert.deepEqual(state().entries.map(e => [e.effectId,e.text]), [["reply","界🦀"]]);
  function emit(effect_id, purpose, revision, status, records) {
    const [page] = buildModelLivePages({
      session_id:"s", turn_id:"t", effect_id, purpose, revision,
      after_seq: revision === 1 ? ({a:2,b:3}[effect_id] ?? 0) : undefined,
      pages: records.length ? [records] : [[]],
      eventCount: records.length ? 4 : 0,
      offset: 0,
      status,
    });
    live({source:"model",target:"s",body:page}, new Uint8Array());
  }
  const idle = state();
  emit("reply","conversation",1,{state:"streaming"},attempt.records);
  assert.equal(state(),idle);
  emit("background","context_compaction",1,{state:"streaming"},attempt.records);
  assert.equal(state(),idle);
  for (const [id, seq] of [["a",3],["b",4]]) {
    emit(id,"conversation",1,{state:"streaming"},attempt.records);
    const beforeMarker = state();
    emit(id,"conversation",2,{state:"committed",fact_seq:seq},[]);
    assert.equal(state(),beforeMarker);
  }
  observe({source:"history",target:"s",body:{kind:"fact",durable_fact_seq:4,fact:settled(3,"a","conversation")}});
  assert.deepEqual(state().liveEntries.map(e => e.effectId),["b"]);
  observe({source:"history",target:"s",body:{kind:"fact",durable_fact_seq:4,fact:settled(4,"b","conversation",{v:2,retain_context:false,records:[]})}});
  assert.deepEqual(state().liveEntries,[]);
  assert.deepEqual(state().entries.map(e => e.effectId),["reply","a"]);
  assert.deepEqual(state().entries.map(e => e.id),["assistant-t/reply","assistant-t/a"]);
  assert.equal(state().activeSessionRunning,false);
  emit("a","conversation",1,{state:"streaming"},attempt.records);
  assert.deepEqual(state().liveEntries,[]);
  controller.dispose();
});

test("Chat reuses only the committed reply at the named Fact and keeps its request metadata", async t => {
  let send;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, {input}, handlers) {
      if (path.includes("/session/surface-observe/")) {
        assert.deepEqual(input.chat, {fact_seq:2, control_seq:0});
        send = (source, body) => handlers.onItem({source, target:"s", body}, new Uint8Array());
      }
      return () => {};
    },
    async call(path) {
      return path.includes("/session/conversation-history/")
        ? {target:"s",body:{durable_seq:2,durable_control_seq:0,running:false,entries:[]}}
        : {body:[]};
    },
  });
  t.after(() => controller.dispose());
  await controller.selectSession("s");
  const state = controller.store.getSnapshot;
  const request = {
    seq:3, settled_seq:3, timestamp_ms:33, turn_id:"t", effect_id:"e", purpose:"conversation",
    first_output_ms:2, elapsed_ms:8, tokens:{input_tokens:10, output_tokens:2},
    failure:{kind:"timeout", safe_summary:"Timed out"}, retry:{effect_id:"again", number:1, delay_ms:500},
  };
  const settle = patch => send("history", {kind:"model_settled", durable_fact_seq:6, request:{...request,...patch}});
  const missing = /committed reply/i;
  assert.throws(() => settle(), missing);
  const records = [
    {k:"event",t:0,e:{type:"content_started",index:0,content:{type:"text"}}},
    {k:"text",i:0,t0:2,s:["界🦀"]},
    {k:"event",t:3,e:{type:"content_finished",index:0}},
    {k:"event",t:8,e:{type:"failed",error:request.failure}},
  ];
  for (const page of buildModelLivePages({revision:1, offset:0, after_seq:2, pages:[records.slice(0,2),records.slice(2)],
    eventCount:4, status:{state:"streaming"}})) send("model", page);
  const pending = state();
  assert.equal(pending.liveEntries[0].text, "界🦀");
  assert.throws(() => settle(), missing);
  const [commit] = buildModelLivePages({revision:2, offset:0, pages:[], eventCount:0, status:{state:"committed", fact_seq:3}});
  send("model", commit);
  assert.equal(state(), pending);
  for (const patch of [{turn_id:"other"},{effect_id:"other"},{purpose:"context_compaction"},{settled_seq:4},{seq:4,settled_seq:4}]) {
    assert.throws(() => settle(patch), missing);
  }
  settle();
  assert.deepEqual(state().liveEntries, []);
  assert.deepEqual(state().modelRequests, [request]);
  assert.deepEqual(controller.turnResult("t").tokens, request.tokens);
  assert.deepEqual(state().entries, [{
    id:"assistant-t/e", role:"assistant", turnId:"t", effectId:"e", factSeq:3, timestampMs:33, text:"界🦀",
    reasoning:undefined, isError:true, notice:{kind:"retry", number:1, delay_ms:500, cause:"timeout"},
  }]);
  const done = state();
  settle();
  assert.equal(state(), done);

  const [next] = buildModelLivePages({revision:1, offset:0, turn_id:"two", after_seq:3,
    pages:[records], eventCount:4, status:{state:"committed", fact_seq:4}});
  send("model", next);
  settle({turn_id:"two", seq:4, settled_seq:4, tokens:{input_tokens:Number.MAX_SAFE_INTEGER, output_tokens:1}});
  assert.equal(controller.turnResult("two").tokens, undefined);
  assert.equal(state().modelRequests.at(-1).tokens, undefined);
});

test("history derives distinct keys for imported rows and model effects scoped to different Turns", async () => {
  const entries = [
    {role:"user",turn_id:"imported-1",fact_seq:1,imported:"question",text:"Question"},
    {role:"assistant",turn_id:"imported-1",fact_seq:1,imported:"answer",text:"Answer"},
    {role:"assistant",turn_id:"first",effect_id:"shared",fact_seq:3,text:"First"},
    {role:"tool",turn_id:"first",effect_id:"command",fact_seq:4,text:""},
    {role:"assistant",turn_id:"second",effect_id:"shared",fact_seq:7,text:"Second"},
  ];
  const controller = new WorkbenchController({
    connected:false,onStatusChange:()=>()=>{}, close(){},
    async call(path) {
      if (!path.includes("/session/conversation-history/")) return {body:[]};
      return {target:"s",body:{durable_seq:7,durable_control_seq:0,last_settled_seq:7,running:false,entries}};
    },
  });
  try {
    await controller.selectSession("s");
    assert.deepEqual(controller.store.getSnapshot().entries.map(e=>e.id),
      ["user-1","imported-1","assistant-first/shared","tool-4","assistant-second/shared"]);
  } finally {
    controller.dispose();
  }
});

test("model observation binds both Session identifiers and checks EOF before retirement", async () => {
  let model;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, _, handlers) {
      if (path.includes("/session/surface-observe/")) model = handlers;
      return () => {};
    },
    async call(path) {
      if (!path.includes("/session/conversation-history/")) return {body:[]};
      return {target:"s",body:{durable_seq:0,durable_control_seq:0,running:false,entries:[]}};
    },
  });
  await controller.selectSession("s");
  const empty = new Uint8Array();
  const [first, second] = buildModelLivePages({
    revision:1, offset:0, status:{state:"streaming"}, eventCount:2,
    pages:[[{k:"text", i:0, t0:0, s:["a"]}], [{k:"text", i:0, t0:1, s:["b"]}]],
  });
  const state = controller.store.getSnapshot;
  try {
    const deliver = (target, body, bytes = empty) => model.onItem({source:"model",target,body},bytes);
    assert.throws(() => deliver("other", first), /target/i);
    assert.throws(() => deliver("s", {...first, session_id:"other"}), /target/i);
    assert.throws(() => deliver("s", first, Uint8Array.of(1)), /binary/i);
    deliver("s", first);
    assert.deepEqual(state().liveEntries, []);
    assert.throws(() => model.onEnd(), /incomplete/i);
    model.onError({kind:"disconnected"});
    deliver("s", first);
    deliver("s", second);
    model.onEnd();
    assert.equal(state().liveEntries[0].text, "ab");
  } finally {
    controller.dispose();
  }
});

test("a different Turn can reuse the model effect and start at revision one", () => {
  const [page] = buildModelLivePages({
    revision:2, after_seq:1, offset:0, status:{state:"streaming"}, eventCount:1,
    pages:[[{k:"text", i:0, t0:0, s:["x"]}]],
  });
  const decoder = new ModelLiveDecoder();
  decoder.push(page);
  const next = decoder.push({...page, turn_id:"other", revision:1});
  assert.equal(next.content.text,"x");
  assert.throws(() => decoder.push({...page, turn_id:"other", revision:1}), /revision/i);
  decoder.resetForReconnect();
  assert.equal(decoder.push({...page, turn_id:"other", revision:1}).content.text,"x");
});

test("only the first page carries the accepted Fact head, including on reconnect", () => {
  const [page] = buildModelLivePages({
    revision:7, after_seq:8, offset:0, status:{state:"streaming"}, eventCount:1,
    pages:[[{k:"text",i:0,t0:0,s:["A"]}]],
  });
  const decoder = new ModelLiveDecoder();
  for (const after_seq of [undefined, -1, 1.5, "1", Number.MAX_SAFE_INTEGER+1]) {
    assert.throws(() => decoder.push({...page, after_seq}), /Fact boundary/i);
  }
  assert.throws(() => decoder.push({...page,status:{state:"committed",fact_seq:8}}), /Fact boundary/i);
  const first = decoder.push(page);
  const update = {...page,revision:8,offset:1,events:2};
  assert.throws(() => decoder.push(update), /Fact boundary/i);
  const next = decoder.push({...update,after_seq:undefined});
  assert.equal(next.after_seq,8);
  assert.equal(next.content.text,"AA");
  decoder.resetForReconnect();
  const reconnected = decoder.push(page);
  assert.notEqual(reconnected.textCursor,first.textCursor);
  assert.deepEqual(reconnected,first);
  assert.equal(next.textCursor,first.textCursor);
});

test("settling an old Turn leaves the new Turn's reply with the same effect in place", () => {
  const live = new LiveTurnReconciler(4);
  const decoder = new ModelLiveDecoder();
  const reply = (turn_id, after_seq) => buildModelLivePages({
    turn_id, effect_id:"shared", revision:1, after_seq, offset:0,
    status:{state:"streaming"}, eventCount:1, pages:[[{k:"text",i:0,t0:0,s:[turn_id]}]],
  })[0];
  for (const [turn, after] of [["old",4],["new",6]]) {
    assert.equal(live.applyLiveSnapshot(decoder.push(reply(turn,after)),4),"row");
  }
  assert.deepEqual(live.visibleLiveMessages().map(row=>row.id),["assistant-old/shared","assistant-new/shared"]);
  assert.equal(live.markDurableSettled("assistant-old/shared",6),true);
  decoder.resetForReconnect();
  assert.equal(live.applyLiveSnapshot(decoder.push(reply("old",4)),6),false);
  assert.deepEqual(live.visibleLiveMessages().map(row=>row.text),["new"]);
});

test("an incomplete revision cannot mix headers, and committed streams are final", () => {
  const [start, end] = buildModelLivePages({
    revision:1, offset:0, status:{state:"committed", fact_seq:8}, eventCount:2,
    pages:[[{k:"text", i:0, t0:0, s:["a"]}], [{k:"text", i:0, t0:1, s:["b"]}]],
  });
  const decoder = new ModelLiveDecoder();
  assert.equal(decoder.push(start), null);
  for (const patch of [{after_seq:0},{count:3}, {revision:2}, {status:{state:"committed",fact_seq:9}}]) {
    assert.throws(() => decoder.push({...end,...patch}), /Inconsistent multi-page/);
  }
  assert.equal(decoder.push(end).content.text, "ab");
  assert.throws(() => decoder.push({...start,revision:2}), /terminal/i);
});

test("model page headers reject invalid counters and terminal states", () => {
  const [page] = buildModelLivePages({
    revision:1, offset:0, status:{state:"streaming"}, eventCount:0, pages:[[]],
  });
  for (const patch of [
    {revision:"1"}, {revision:0.5}, {count:1.5}, {status:{state:"lost"}},
    {status:{state:"committed",fact_seq:"2"}}, {encoded_bytes:5000.5},
    {records:null}, {turn_id:""}, {effect_id:7},
  ]) assert.throws(() => new ModelLiveDecoder().push({...page,...patch}), /Invalid ModelLivePage/);
});

test("live text coalesces per frame and a terminal preserves the latest complete revision", async () => {
  const empty = new Uint8Array();
  for (const mode of ["terminal", "next", "error", "abandon", "abandon-error"]) {
    const nextTurn = mode === "next";
    let model, observations;
    const controller = new WorkbenchController({
      connected:true, onStatusChange:() => () => {}, close() {},
      subscribe(path, _, handlers) {
        if (path.includes("/session/surface-observe/")) model = observations = handlers;
        return () => {};
      },
      async call(path) {
        if (!path.includes("/session/conversation-history/")) return {body:[]};
        return {target:"s",body:{durable_seq:0,durable_control_seq:0,running:true,entries:[]}};
      },
    });
    await controller.selectSession("s");
    const state = controller.store.getSnapshot;
    const [page] = buildModelLivePages({
      revision:1,offset:0,status:{state:"streaming"},eventCount:1,
      pages:[[{k:"text",i:0,t0:0,s:["answer"]}]],
    });
    const deliver = body => model.onItem({source:"model",target:"s",body},empty);
    const original = globalThis.window;
    const queued = new Map();
    try {
      globalThis.window = Object.assign(new EventTarget(), {
        requestAnimationFrame(callback) {
          assert.equal(queued.size,0);
          queued.set(0,callback);
          return 0;
        },
        cancelAnimationFrame(id) { queued.delete(id); },
      });
      deliver(page);
      assert.equal(state().liveEntries[0].text, "answer");
      assert.equal(queued.size, 0, "first content leaves no idle frame");
      const more = n => deliver({...page, revision:n, after_seq:undefined, offset:n-1, events:n,
        encoded_bytes:page.encoded_bytes + n * 100, records:[{k:"text",i:0,t0:n,s:[String(n)]}]});
      more(2);
      more(3);
      assert.equal(queued.size, 1);
      assert.equal(state().liveEntries[0].text, "answer");
      const frame = queued.get(0);
      queued.clear();
      frame();
      assert.equal(state().liveEntries[0].text, "answer23");
      more(4);
      assert.equal(state().liveEntries[0].text, "answer23", "the next burst also waits for a frame");
      assert.equal(queued.size, 1);
      const abandon = nextTurn || mode.startsWith("abandon");
      if (abandon) {
        deliver({...page, revision:5, after_seq:undefined, status:{state:"abandoned"}, events:0, records:[]});
        assert.deepEqual(state().liveEntries, []);
      }
      if (nextTurn) {
        deliver({...page, turn_id:"next", effect_id:"other"});
        assert.equal(state().liveEntries[0].text, "answer");
      }
      if (mode.endsWith("error")) model.onItem({target:"s",source:"model",stopped:true});
      observations.onItem({source:"history",target:"s",body:{kind:"fact", durable_fact_seq:1,
        fact:{seq:1, type:"turn_terminal", turn_id:"t"}}});
      assert.equal(queued.size, 0, "the terminal publishes every remaining update once");
      const expected = nextTurn ? ["answer"] : abandon ? [] : ["answer234"];
      assert.deepEqual(state().liveEntries.map(item => item.text), expected);
      assert.equal(state().activeSessionRunning, expected.length > 0);
    } finally {
      controller.dispose();
      if (original === undefined) delete globalThis.window;
      else globalThis.window = original;
    }
  }
});

test("typed-array and legacy decoders accept only canonical padded base64", () => {
  function check() {
    for (const canonical of ["", "/w==", "//8=", "////", "AA==", "AAA=", "Qf/+AQ=="]) {
      assert.deepEqual(Buffer.from(decodeBase64Strict(canonical)), Buffer.from(canonical, "base64"));
    }
    for (const invalid of ["/x==", "//9=", "A===", "A=AA", "==AA", "A A=", "AAA", "AAA\n", "AA==\r\n", "AA\t==", "--__"]) {
      assert.throws(() => decodeBase64Strict(invalid));
    }
  }
  check();
  const native = Uint8Array.fromBase64;
  if (native) {
    try {
      Uint8Array.fromBase64 = undefined;
      check();
    } finally {
      Uint8Array.fromBase64 = native;
    }
  }
});

function buildModelLivePages({
  session_id = "s",
  turn_id = "t",
  effect_id = "e",
  purpose = "conversation",
  revision,
  pages,
  eventCount,
  offset,
  status,
  encoded_bytes,
  after_seq = revision === 1 ? 0 : undefined,
}) {
  const list = pages.length ? pages : [[]];
  const computedBytes = encoded_bytes ?? Math.max(
    4139,
    4139 + list.reduce((sum, records) => sum + JSON.stringify(records).length, 0),
  );
  return list.map((records, index) => ({
    ...(index === 0 && after_seq !== undefined ? {after_seq} : {}),
    session_id,
    turn_id,
    effect_id,
    purpose,
    revision,
    index,
    offset,
    count: list.length,
    events: eventCount,
    encoded_bytes: computedBytes,
    status,
    records,
  }));
}

test("packed JSON model records enforce u32 indices, block types, and delta record discipline", () => {
  function read(records, eventCount = 1) {
    const [page] = buildModelLivePages({
      revision: 1,
      offset: 0,
      status: { state: "streaming" },
      pages: [records],
      eventCount,
    });
    return new ModelLiveDecoder().push(page);
  }
  for (const elapsed of [0, 127, 128, 0xffffffff, Number.MAX_SAFE_INTEGER]) {
    assert.deepEqual(
      read([{ k: "reasoning", i: 0xffffffff, t0: elapsed, s: ["A"] }]).content,
      { text: "", reasoning: "A" },
    );
  }
  assert.throws(() => read([{ k: "event", t: 0, e: { type: "content_delta", index: 0, delta: { type: "text", value: "A" } } }]), /packed delta/i);
  assert.throws(() => read([{ k: "tool_args", i: 0x100000000, t0: 0, s: [""] }]), /malformed/i);
  assert.throws(() => read([
    { k: "text", i: 0, t0: 0, s: ["A"] },
    { k: "reasoning", i: 0, t0: 1, s: ["B"] },
  ], 2), /block type mismatch/i);
  assert.throws(() => read([{ k: "text", i: 0, t0: 0, dt: [1], s: ["A"] }]), /malformed/i);
  assert.throws(() => read([{k:"text",i:0,t0:Number.MAX_SAFE_INTEGER,dt:[1],s:["x","y"]}],2), /timing/i);
  assert.throws(() => read([{ k: "text_part", i: 0, t: 0, s: "half", more: true }], 1), /unterminated/i);
});

test("structural fragments count once and cannot be interleaved or disguise deltas", () => {
  const payload = JSON.stringify({type:"finished",reason:"stop",replay:{namespace:"fixture",version:1,value:"汉🦀".repeat(36_000)}});
  const part = (s, more) => ({k:"event_part", t:3, s, more});
  const first = part(payload.slice(0, 60_000), true);
  const last = part(payload.slice(60_000), false);
  const pages = (records, eventCount = 1) => buildModelLivePages({
    revision:1, offset:0, status:{state:"streaming"}, pages:records.map(r=>[r]), eventCount,
  });
  const decoder = new ModelLiveDecoder();
  const [start, end] = pages([first, last]);
  assert.equal(decoder.push(start), null);
  const snapshot = decoder.push(end);
  assert.equal(snapshot.eventCount, 1);
  assert.deepEqual(snapshot.content, {text:"", reasoning:""});
  const reject = (records, message) => {
    const reader = new ModelLiveDecoder();
    assert.throws(() => pages(records).forEach(p => reader.push(p)), message);
  };
  reject([first], /unterminated/i);
  reject([first,{...last,t:4}],/mismatched/i);
  reject([first,{k:"text_part",i:0,t:3,s:"x",more:false}],/mismatched/i);
  reject([first,{k:"text",i:0,t0:3,s:["x"]}],/unterminated/i);
  reject([part(JSON.stringify({type:"content_delta"}),false)],/packed delta/i);
  reject([part("[]",false)],/structural/i);
  reject([part("",false)],/malformed/i);
});

test("live token accounting advances over arguments without retaining them as transcript text", () => {
  const records = [
    { k:"event", t:0, e:{type:"content_started",index:0,content:{type:"tool_call",id:"call",name:"list",kind:"function"}} },
    { k:"tool_args", i:0, t0:1, s:['{"path":'], },
    { k:"tool_args_part", i:0, t:2, s:'"secret-path"}', more:false },
    { k:"event", t:3, e:{type:"content_finished",index:0} },
  ];
  const [page] = buildModelLivePages({revision:1, offset:0, status:{state:"streaming"}, pages:[records], eventCount:4});
  const decoder = new ModelLiveDecoder();
  const snapshot = decoder.push(page);
  assert.equal(snapshot.eventCount, 4);
  assert.deepEqual(snapshot.content, {text:"",reasoning:""});
  assert.throws(() => decoder.push({...page,revision:2,after_seq:undefined,offset:4,events:5,encoded_bytes:page.encoded_bytes+50,
    records:[{k:"tool_args",i:0,t0:20,s:["late"]}]}), /after block end/);
});

test("argument updates reuse the transcript and do not republish visible replies", () => {
  const decoder = new ModelLiveDecoder();
  const live = new LiveTurnReconciler();
  const [opening] = buildModelLivePages({
    revision:1, offset:0, status:{state:"streaming"}, eventCount:4, encoded_bytes:5000,
    pages:[[
      {k:"event", t:0, e:{type:"content_started",index:0,content:{type:"text"}}},
      {k:"text",i:0,t0:1,s:["Checking"]},
      {k:"event",t:2,e:{type:"content_finished",index:0}},
      {k:"event",t:3,e:{type:"content_started",index:1,content:{type:"tool_call"}}},
    ]],
  });
  const first = decoder.push(opening);
  assert.equal(live.applyLiveSnapshot(first, 0), "row");
  const initial = live.visibleLiveMessages()[0];
  const next = decoder.push({...opening, revision:2, after_seq:undefined, offset:4, events:5, encoded_bytes:5100,
    records:[{k:"tool_args",i:1,t0:4,s:["private argument"]}]});
  assert.equal(next.eventCount,5);
  assert.equal(live.applyLiveSnapshot(next, 0), false);
  assert.equal(live.visibleLiveMessages()[0], initial);
  assert.deepEqual(first.content,{text:"Checking",reasoning:""});
  assert.equal(next.content,first.content);
  const status = decoder.push({...opening,revision:3,after_seq:undefined,offset:5,events:7,encoded_bytes:5200,
    records:[{k:"event",t:5,e:{type:"content_finished",index:1}},{k:"event",t:6,e:{type:"usage"}}]});
  assert.equal(status.content,first.content);
  const after = decoder.push({...opening, revision:4, after_seq:undefined, offset:7, events:8, encoded_bytes:5300,
    records:[{k:"text",i:2,t0:7,s:[" now"]}]});
  assert.equal(first.content.text,"Checking");
  assert.equal(live.applyLiveSnapshot(after, 0), "content");
  assert.equal(live.visibleLiveMessages()[0].text, "Checking now");
  assert.throws(() => decoder.push({...opening, revision:5, after_seq:undefined, offset:8, events:9, encoded_bytes:5400,
    records:[{k:"text",i:0,t0:8,s:["late"]}]}), /after block end/);
});

test("settled and live transcripts project mixed blocks in index order", () => {
  const records = [
    { k: "text", i: 4, t0: 0, s: ["second"] },
    { k: "reasoning", i: 1, t0: 0, s: ["why"] },
    { k: "tool_args", i: 2, t0: 0, s: ["hidden argument"] },
    { k: "text", i: 0, t0: 0, s: ["first "] },
  ];
  const expected = { text: "first second", reasoning: "why" };
  assert.deepEqual(decodeSettledAttempt({ v: 2, retain_context: true, records }), expected);
  assert.deepEqual(decodeSettledAttempt({ v: 1, retain_context: true, records }), { text: "", reasoning: "" });
  assert.deepEqual(decodeSettledAttempt({ v: 2, retain_context: true, records: [...records, { k: "bad" }] }), { text: "", reasoning: "" });
  const [page] = buildModelLivePages({
    session_id: "s",
    turn_id: "t",
    effect_id: "e",
    revision: 1,
    offset: 0,
    status: { state: "streaming" },
    pages: [records],
    eventCount: records.length,
  });
  const reconciler = new LiveTurnReconciler();
  const decoder = new ModelLiveDecoder();
  const first = decoder.push(page);
  reconciler.applyLiveSnapshot(first, 0);
  assert.deepEqual(reconciler.visibleLiveMessages(), [
    { id: "assistant-t/e", role: "assistant", streaming: true, effectId: "e", turnId: "t", ...expected,
      textCursor:first.textCursor, reasoningCursor:first.reasoningCursor },
  ]);
  const suffix = [
    {k:"text",i:0,t0:1,s:["middle "]},
    {k:"reasoning",i:1,t0:2,s:["?"]},
    {k:"text",i:0xffffffff,t0:3,s:[" last"]},
    {k:"text",i:3,t0:4,s:["third "]},
  ];
  const all = [...records, ...suffix];
  const next = decoder.push({...page,revision:2,after_seq:undefined,offset:records.length,events:all.length,
    encoded_bytes:page.encoded_bytes+500,records:suffix});
  assert.deepEqual(next.content,{text:"first middle third second last",reasoning:"why?"});
  assert.notEqual(next.textCursor,first.textCursor);
  assert.equal(next.textCursor.blockId,0xffffffff);
  assert.equal(next.reasoningCursor,first.reasoningCursor);
  assert.deepEqual(next.content,decodeSettledAttempt({v:2,records:all}));
  assert.deepEqual(first.content,expected);
});

test("ModelLiveDecoder reassembles multi-page part splits, incremental event offsets, and reconciles Committed/Abandoned with zero drop or ghosting", () => {
  const decoder = new ModelLiveDecoder();
  const reconciler = new LiveTurnReconciler();

  const session_id = "sess-live-1";
  const turn_id = "turn-live-1";
  const effect_id = "effect-live-1";

  // 1. Revision 1: Initial packed JSON streaming events (5 original events).
  const rev1Records = [
    { k: "event", t: 5, e: { type: "content_started", index: 0, content: { type: "reasoning" } } },
    { k: "reasoning", i: 0, t0: 12, s: ["Analyzing invariants..."] },
    { k: "event", t: 20, e: { type: "content_finished", index: 0 } },
    { k: "event", t: 25, e: { type: "content_started", index: 1, content: { type: "text" } } },
    { k: "text", i: 1, t0: 30, s: ["Hello, world! "] },
  ];
  const pagesRev1 = buildModelLivePages({
    session_id,
    turn_id,
    effect_id,
    revision: 1,
    pages: [rev1Records],
    eventCount: 5,
    offset: 0,
    status: { state: "streaming" },
    encoded_bytes: 5000,
  });
  assert.equal(pagesRev1.length, 1);

  const snap1 = decoder.push(pagesRev1[0]);
  assert.ok(snap1);
  reconciler.applyLiveSnapshot(snap1, 0);
  assert.deepEqual(reconciler.visibleLiveMessages(), [
    {
      id: `assistant-${turn_id}/${effect_id}`,
      role: "assistant",
      streaming: true,
      effectId: effect_id,
      turnId: turn_id,
      textCursor:snap1.textCursor, reasoningCursor:snap1.reasoningCursor,
      text: "Hello, world! ",
      reasoning: "Analyzing invariants...",
    },
  ]);

  // 2. Revision 2: Oversized single delta split across 2 pages via `text_part` (`more: true -> false`), anchored at offset=5!
  const partA = "A".repeat(150_000);
  const partB = "B".repeat(50_000);
  const pagesRev2 = buildModelLivePages({
    session_id,
    turn_id,
    effect_id,
    revision: 2,
    pages: [
      [{ k: "text_part", i: 1, t: 45, s: partA, more: true }],
      [
        { k: "text_part", i: 1, t: 45, s: partB, more: false },
        { k: "event", t: 50, e: { type: "content_finished", index: 1 } },
        { k: "event", t: 55, e: { type: "finished", reason: "stop" } },
      ],
    ],
    eventCount: 8,
    offset: 5,
    status: { state: "streaming" },
    encoded_bytes: 210_000,
  });
  assert.equal(pagesRev2.length, 2);

  assert.equal(decoder.push(pagesRev2[0]), null, "intermediate page must not emit partial snapshot");
  const snap2 = decoder.push(pagesRev2[1]);
  assert.ok(snap2);
  assert.deepEqual(snap1.content,{text:"Hello, world! ",reasoning:"Analyzing invariants..."});
  assert.equal(snap2.reasoningCursor,snap1.reasoningCursor);
  assert.equal(snap2.textCursor,snap1.textCursor);
  const expectedFullText = `Hello, world! ${partA}${partB}`;
  reconciler.applyLiveSnapshot(snap2, 0);
  assert.equal(reconciler.visibleLiveMessages()[0]?.text, expectedFullText);

  // The Host releases its retained prefix when it publishes the commit marker.
  const handoff = new LiveTurnReconciler();
  handoff.applyLiveSnapshot(snap2, 0);
  const [shown] = handoff.visibleLiveMessages();
  const [marker] = buildModelLivePages({
    session_id,
    turn_id,
    effect_id,
    revision: 3,
    after_seq: 1,
    pages: [[]],
    eventCount: 0,
    offset: 0,
    status: { state: "committed", fact_seq: 19 },
  });
  const markerSnapshot = new ModelLiveDecoder().push(marker);
  handoff.applyLiveSnapshot(markerSnapshot, 0);
  assert.strictEqual(handoff.visibleLiveMessages()[0], shown);
  const lateSubscriber = new LiveTurnReconciler();
  lateSubscriber.applyLiveSnapshot(markerSnapshot, 19);
  assert.deepEqual(lateSubscriber.visibleLiveMessages(), []);
  handoff.markDurableSettled(snap2.id, 19);
  assert.deepEqual(handoff.visibleLiveMessages(), []);

  // 3. Revision 3: Status-only transition to `Committed { fact_seq: 19 }` (0 new records, offset === 8).
  const pagesRev3 = buildModelLivePages({
    session_id,
    turn_id,
    effect_id,
    revision: 3,
    pages: [[]],
    eventCount: 8,
    offset: 8,
    status: { state: "committed", fact_seq: 19 },
    encoded_bytes: 210_000,
  });
  assert.equal(pagesRev3.length, 1);
  assert.equal(pagesRev3[0].records.length, 0);
  const snap3 = decoder.push(pagesRev3[0]);
  assert.ok(snap3);
  reconciler.applyLiveSnapshot(snap3, 0);

  // Before durable history catches up to seq 19, the committed live message stays visible (ZERO drop!).
  assert.equal(reconciler.visibleLiveMessages().length, 1);
  assert.equal(reconciler.visibleLiveMessages()[0]?.text, expectedFullText);

  // Once durable history delivers seq 19, live snapshot retires atomically (ZERO ghosting!).
  reconciler.markDurableSettled(snap3.id, 19);
  assert.equal(
    reconciler.visibleLiveMessages().length,
    0,
    "settled live message must retire once durable watermark reaches fact_seq",
  );

  // 4. Reconnect mid-attempt + `Abandoned` attempt cleanup (ZERO ghosting!).
  decoder.resetForReconnect();
  const abandonedEffect = "effect-abandoned-2";
  const partialPages = buildModelLivePages({
    session_id,
    turn_id: "turn-2",
    effect_id: abandonedEffect,
    revision: 1,
    after_seq: 19,
    pages: [[
      { k: "event", t: 1, e: { type: "content_started", index: 0, content: { type: "text" } } },
      { k: "text", i: 0, t0: 4, s: ["Transient retry partial..."] },
    ]],
    eventCount: 2,
    offset: 0,
    status: { state: "streaming" },
  });
  reconciler.applyLiveSnapshot(decoder.push(partialPages[0]), 19);
  assert.equal(reconciler.visibleLiveMessages().length, 1);

  const abandonPages = buildModelLivePages({
    session_id,
    turn_id: "turn-2",
    effect_id: abandonedEffect,
    revision: 2,
    pages: [[]],
    eventCount: 0,
    offset: 0,
    status: { state: "abandoned" },
  });
  reconciler.applyLiveSnapshot(decoder.push(abandonPages[0]), 19);
  assert.equal(
    reconciler.visibleLiveMessages().length,
    0,
    "abandoned live attempt must disappear immediately with zero ghosting",
  );
  decoder.finish();
});

test("live page admission bounds decoded text against encoded_bytes and requires exact event count", () => {
  const [first] = buildModelLivePages({
    session_id: "s",
    turn_id: "t",
    effect_id: "e",
    revision: 1,
    pages: [[{ k: "text", i: 0, t0: 0, s: ["AAAAAAAAAA"] }]],
    eventCount: 1,
    offset: 0,
    status: { state: "streaming" },
    encoded_bytes: 5,
  });
  assert.throws(() => new ModelLiveDecoder().push(first), /capacity/);
  assert.throws(() => new ModelLiveDecoder().push({ ...first, encoded_bytes: 5000, events: 2 }), /event count/);
  assert.throws(() => new ModelLiveDecoder().push({ ...first, encoded_bytes: 5000, events: undefined }), /Invalid ModelLivePage/);
});

test("ModelLiveDecoder rejects out-of-order pages, non-monotonic revisions, and truncated multi-page EOF", () => {
  const decoder = new ModelLiveDecoder();
  const pages = buildModelLivePages({
    session_id: "s1",
    turn_id: "t1",
    effect_id: "e1",
    revision: 1,
    pages: [
      [
        { k: "event", t: 0, e: { type: "content_started", index: 0, content: { type: "text" } } },
        { k: "text_part", i: 0, t: 1, s: "X".repeat(100_000), more: true },
      ],
      [{ k: "text_part", i: 0, t: 1, s: "Y".repeat(60_000), more: false }],
    ],
    eventCount: 2,
    offset: 0,
    status: { state: "streaming" },
    encoded_bytes: 170_000,
  });
  assert.equal(pages.length, 2);

  // Pushing page index 1 first is rejected.
  assert.throws(() => decoder.push(pages[1]), /Invalid ModelLivePage/);

  // Pushing page 0 then calling finish() before page 1 is rejected as incomplete EOF.
  const partialDecoder = new ModelLiveDecoder();
  assert.equal(partialDecoder.push(pages[0]), null);
  assert.throws(() => partialDecoder.finish(), /Incomplete multi-page/);
});

test("restarting a visible model block cannot reuse an append cursor of the same length", () => {
  const decoder = new ModelLiveDecoder();
  const [page] = buildModelLivePages({
    revision:1, offset:0, status:{state:"streaming"}, eventCount:1,
    pages:[[{k:"text",i:1,t0:0,s:["old"]}]],
  });
  const first = decoder.push(page);
  const second = decoder.push({...page,after_seq:undefined,revision:2,offset:1,events:3,
    encoded_bytes:page.encoded_bytes+200, records:[
      {k:"event",t:1,e:{type:"content_started",index:1,content:{type:"text"}}},
      {k:"text",i:1,t0:2,s:["new"]},
    ]});
  assert.equal(second.content.text,"new");
  assert.notEqual(second.textCursor,first.textCursor);
});

test("named calls publish selected labels before dispatch without copying code, bodies or nested labels", () => {
  const records = [
    {k:"event", t:0, e:{type:"content_started", index:0, content:{type:"tool_call",name:"run_code"}}},
    {k:"tool_args", i:0, t0:1, s:['{"code":"return 42","nested":{"description":"secret"},"description":"Check']},
    {k:"event", t:2, e:{type:"content_started", index:1, content:{type:"tool_call",name:"write"}}},
    {k:"tool_args_part", i:1, t:3, s:'{"file_path":"s\\u00',more:false},
  ];
  const [page] = buildModelLivePages({revision:1, offset:0, status:{state:"streaming"}, pages:[records], eventCount:4});
  const decoder = new ModelLiveDecoder();
  const live = new LiveTurnReconciler();
  assert(live.applyLiveSnapshot(decoder.push(page),0));
  const [program,write] = live.visibleLiveMessages();
  assert.equal(program.toolPhase,"preparing");
  assert.deepEqual(program.toolMeta,{description:"Check"});
  assert.equal(write.toolName,"write");
  assert.equal(write.toolMeta,undefined);
  const next = decoder.push({...page, revision:2, after_seq:undefined, offset:4, events:6,
    encoded_bytes:page.encoded_bytes+180, records:[
      {k:"tool_args",i:0,t0:4,s:[' tests"}']},
      {k:"tool_args",i:1,t0:5,s:['72c/one.ts","content":"only in the file"}']},
    ]});
  assert(live.applyLiveSnapshot(next,0));
  const rows = live.visibleLiveMessages();
  assert.deepEqual(rows.map(row=>row.toolMeta),[{description:"Check tests"},{path:"src/one.ts"}]);
  assert.deepEqual(next.content,{text:"",reasoning:""});
  assert.doesNotMatch(JSON.stringify(rows),/secret|return 42|only in the file/);
  assert(live.markDurableSettled(next.id,5));
  assert.deepEqual(live.visibleLiveMessages(),[]);
});

test("tool preview decodes only the published label across packed fragments and pages", t => {
  const body = String.raw`{"code":"return \"body\" \\\\","next":{"description":"nested"},"descrip\u0074ion":"开\u59cb\" a\\b"}`;
  const start = {k:"event",t:0,e:{type:"content_started",index:0,content:{type:"tool_call",name:"run_code"}}};
  const deltas = s => ({k:"tool_args",t0:1,i:0,s,dt:Array(s.length-1).fill(0)});
  const [first,last] = buildModelLivePages({
    revision:1,offset:0,status:{state:"streaming"},eventCount:1+body.length,
    pages:[[start,deltas([...body.slice(0,-5)])],[deltas([...body.slice(-5)])]],
  });
  const decoder = new ModelLiveDecoder();
  const parse = t.mock.method(JSON, "parse");
  assert.equal(decoder.push(first),null);
  const [tool] = decoder.push(last).preparing;
  assert.deepEqual(tool.toolMeta,{description:'开始" a\\b'});
  assert.equal(parse.mock.calls.filter(call=>call.arguments[0].startsWith('"开')).length,1);
});

test("a path waits for its unescaped closing quote at every argument boundary", () => {
  const path = 'dir/"draft"\\\\notes.md';
  const args = JSON.stringify({nested:{file_path:"other"},file_path:path,content:"body"});
  const valueEnd = args.lastIndexOf('","content"')+1;
  for (let split=1;split<args.length;split++) {
    const decoder = new ModelLiveDecoder();
    const part = value => ({k:"tool_args",t0:1,i:0,s:[value]});
    const emit = (records, revision, offset) => decoder.push(buildModelLivePages({
      revision,offset,status:{state:"streaming"},pages:[records],eventCount:revision+1,
      encoded_bytes:500+revision,
    })[0]).preparing[0].toolMeta;
    const start={k:"event",t:0,e:{type:"content_started",index:0,content:{type:"tool_call",name:"write"}}};
    assert.deepEqual(emit([start,part(args.slice(0,split))],1,0),split<valueEnd?undefined:{path});
    assert.deepEqual(emit([part(args.slice(split))],2,2),{path});
  }
});

test("closing an unchanged label and streaming an undisplayed body preserve the call rows", () => {
  const decoder=new ModelLiveDecoder();
  const emit=(revision,offset,records) => decoder.push(buildModelLivePages({
    revision,offset,status:{state:"streaming"},pages:[records],eventCount:offset+records.length,
    encoded_bytes:500+revision,
  })[0]).preparing;
  const delta=s=>({k:"tool_args",t0:1,i:0,s:[s]});
  const start={k:"event",t:0,e:{type:"content_started",index:0,content:{type:"tool_call",name:"bash"}}};
  const shown = emit(1,0,[start,delta('{"description":"Confirm')]);
  assert.deepEqual(shown[0].toolMeta,{description:"Confirm"});
  assert.equal(emit(2,2,[delta('","command":"')]),shown);
  assert.equal(emit(3,3,[delta('printf hidden"}')]),shown);
  assert.equal(emit(4,4,[{k:"event",t:3,e:{type:"content_started",index:0,content:{type:"text"}}}]),undefined);
});
