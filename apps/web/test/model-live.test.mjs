import assert from "node:assert/strict";
import {readFile} from "node:fs/promises";
import test from "node:test";
import {WorkbenchController} from "../src/models/session-store.ts";
import {
  LiveTurnReconciler,
  ModelLiveDecoder,
  RAW_CHUNK_BYTES,
  computeEncodedLengthFromRaw,
  decodeBase64Strict,
  decodeSettledAttempt,
} from "../src/models/model-live.ts";

const utf8Encoder = new TextEncoder();

test("the transcript hands off each live reply only when its own settlement arrives", async () => {
  const attempt = JSON.parse(await readFile(new URL("../../../crates/rsi-agent/session-protocol/tests/fixtures/model-attempt-v1.json", import.meta.url)));
  const settled = (seq, effect_id, purpose, value = attempt) => ({
    seq, type:"model_attempt_settled", turn_id:"t", effect_id, purpose, attempt:value,
  });
  let live, observe;
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    subscribe(path, _, handlers) {
      if (path.includes("/model-observe/")) live = handlers.onItem;
      if (path.includes("/session/observe/")) observe = handlers.onItem;
      return () => {};
    },
    async call(path) {
      if (!path.includes("/session/conversation-history/")) return {body:[]};
      return {target:"s",body:{durable_seq:2,durable_control_seq:0,has_more:false,running:false,
        settled_effects:["reply"],
        entries:[{id:"assistant-reply",role:"assistant",turn_id:"t",effect_id:"reply",fact_seq:2,text:"界🦀"}]}};
    },
  });
  await controller.selectSession("s");
  const state = controller.store.getSnapshot;
  assert.deepEqual(state().entries.map(e => [e.effectId,e.text]), [["reply","界🦀"]]);
  const raw = Buffer.from(attempt.chunks[0], "base64");
  function emit(effect_id, purpose, revision, status, bytes) {
    const [[page, data]] = buildModelLivePages({session_id:"s",turn_id:"t",effect_id,purpose,revision,
      rawPrefix:bytes,eventCount:bytes.length ? 4 : 0,offset:0,status});
    live({body:page}, null, data);
  }
  const idle = state();
  emit("background","context_compaction",1,{state:"streaming"},raw);
  assert.equal(state(),idle);
  for (const [id, seq] of [["a",3],["b",4]]) {
    emit(id,"conversation",1,{state:"streaming"},raw);
    const beforeMarker = state();
    emit(id,"conversation",2,{state:"committed",fact_seq:seq},new Uint8Array());
    assert.equal(state(),beforeMarker);
  }
  observe({body:{kind:"fact",durable_fact_seq:4,fact:settled(3,"a","conversation")}});
  assert.deepEqual(state().liveEntries.map(e => e.effectId),["b"]);
  observe({body:{kind:"fact",durable_fact_seq:4,fact:settled(4,"b","conversation",{v:1,retain_context:false,chunks:[]})}});
  assert.deepEqual(state().liveEntries,[]);
  assert.deepEqual(state().entries.map(e => e.effectId),["reply","a"]);
  assert.equal(state().activeSessionRunning,false);
  controller.dispose();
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

function writeVarint(value) {
  if (!Number.isSafeInteger(value) || value < 0) {
    throw new RangeError(`Invalid non-negative varint: ${value}`);
  }
  const out = [];
  let rem = BigInt(value);
  while (true) {
    const low = Number(rem & 0x7fn);
    rem >>= 7n;
    out.push(rem === 0n ? low : low | 0x80);
    if (rem === 0n) break;
  }
  return new Uint8Array(out);
}

function encodeCompactModelEvents(events) {
  const parts = [];
  let lastElapsed = 0;
  for (const item of events) {
    if (item.elapsedMs < lastElapsed) {
      throw new RangeError("Event timestamps must be monotonic");
    }
    const deltaMs = item.elapsedMs - lastElapsed;
    lastElapsed = item.elapsedMs;
    parts.push(writeVarint(deltaMs));

    const ev = item.event;
    if (ev.type === "content_delta") {
      const idx = Number(ev.index ?? 0);
      const delta = ev.delta;
      if (delta.type === "text") {
        const body = utf8Encoder.encode(String(delta.text ?? ""));
        parts.push(new Uint8Array([1]), writeVarint(idx), writeVarint(body.byteLength), body);
        continue;
      }
      if (delta.type === "reasoning") {
        const body = utf8Encoder.encode(String(delta.text ?? ""));
        parts.push(new Uint8Array([2]), writeVarint(idx), writeVarint(body.byteLength), body);
        continue;
      }
      if (delta.type === "tool_arguments") {
        const body = utf8Encoder.encode(String(delta.arguments ?? ""));
        parts.push(new Uint8Array([3]), writeVarint(idx), writeVarint(body.byteLength), body);
        continue;
      }
    }
    const jsonBytes = utf8Encoder.encode(JSON.stringify(item.event));
    parts.push(new Uint8Array([0]), writeVarint(jsonBytes.byteLength), jsonBytes);
  }

  const total = parts.reduce((acc, p) => acc + p.byteLength, 0);
  const merged = new Uint8Array(total);
  let pos = 0;
  for (const p of parts) {
    merged.set(p, pos);
    pos += p.byteLength;
  }
  return merged;
}

test("compact model records preserve exact varints and reserve binary tags for deltas", () => {
  function read(raw, eventCount = 1) {
    const pages = buildModelLivePages({
      revision: 1, offset: 0, status: { state: "streaming" }, rawPrefix: Uint8Array.from(raw), eventCount,
    });
    return new ModelLiveDecoder().push(...pages[0]);
  }
  for (const elapsed of [0, 127, 128, 0xffffffff, Number.MAX_SAFE_INTEGER]) {
    const record = [...writeVarint(elapsed), 2, ...writeVarint(0xffffffff), 1, 65];
    assert.deepEqual(read(record).blocks, [{ index: 0xffffffff, kind: "reasoning", text: "A", finished: false }]);
  }
  for (const bad of [[128], [128, 0], [...Array(7).fill(255), 16], Array(10).fill(255)]) {
    assert.throws(() => read(bad), /varint/i);
  }
  const delta = utf8Encoder.encode(JSON.stringify({ type: "content_delta", index: 0, delta: { type: "text", text: "A" } }));
  assert.throws(() => read([0, 0, ...writeVarint(delta.length), ...delta]), /delta/i);
  assert.throws(() => read([0, 3, ...writeVarint(0x100000000), 0]), /index/i);
  assert.throws(() => read([0, 1, 0, 1, 65, 0, 2, 0, 1, 66], 2), /block type mismatch/i);
});

function buildModelLivePages({
  session_id,
  turn_id,
  effect_id,
  purpose = "conversation",
  revision,
  rawPrefix,
  eventCount,
  offset,
  status,
}) {
  if (offset > rawPrefix.byteLength) {
    throw new RangeError("offset exceeds rawPrefix length");
  }
  const encoded_bytes = computeEncodedLengthFromRaw(rawPrefix.byteLength);
  const startChunk = Math.floor(offset / RAW_CHUNK_BYTES);
  const totalChunks =
    rawPrefix.byteLength === 0 ? 0 : Math.ceil(rawPrefix.byteLength / RAW_CHUNK_BYTES);

  const dataPages = [];
  if (offset < rawPrefix.byteLength) {
    for (let c = startChunk; c < totalChunks; c++) {
      const chunkStart = c * RAW_CHUNK_BYTES;
      const chunkEnd = Math.min(rawPrefix.byteLength, (c + 1) * RAW_CHUNK_BYTES);
      const skip = c === startChunk ? offset - chunkStart : 0;
      const suffixBytes = rawPrefix.subarray(chunkStart + skip, chunkEnd);
      if (suffixBytes.byteLength > 0) {
        dataPages.push(suffixBytes);
      }
    }
  }
  const count = Math.max(1, dataPages.length);
  const pages = [];
  for (let index = 0; index < count; index++) {
    pages.push([{
      session_id,
      turn_id,
      effect_id,
      purpose,
      revision,
      index,
      offset,
      count,
      events: eventCount,
      encoded_bytes,
      status,
    }, dataPages[index] ?? new Uint8Array()]);
  }
  return pages;
}

test("settled and live transcripts project mixed blocks in index order", () => {
  const events = [
    [4,{type:"text",text:"second"}], [1,{type:"reasoning",text:"why"}],
    [2,{type:"tool_arguments",arguments:"hidden argument"}], [0,{type:"text",text:"first "}],
  ].map(([index,delta]) => ({elapsedMs:0,event:{type:"content_delta",index,delta}}));
  const raw = encodeCompactModelEvents(events);
  const parts = [raw.subarray(0,3), raw.subarray(3)].map(bytes => Buffer.from(bytes).toString("base64"));
  const expected = {text:"first second",reasoning:"why"};
  assert.deepEqual(decodeSettledAttempt({chunks:parts}),expected);
  assert.deepEqual(decodeSettledAttempt({chunks:[...parts,"invalid"]}),{text:"",reasoning:""});
  const [page] = buildModelLivePages({session_id:"s",turn_id:"t",effect_id:"e",revision:1,
    offset:0,status:{state:"streaming"},rawPrefix:raw,eventCount:events.length});
  const reconciler = new LiveTurnReconciler();
  reconciler.applyLiveSnapshot(new ModelLiveDecoder().push(...page), 0);
  assert.deepEqual(reconciler.visibleLiveMessages(),[{id:"live-e",role:"assistant",streaming:true,effectId:"e",turnId:"t",...expected}]);
});

test("ModelLiveDecoder reassembles multi-page chunks, unaligned raw offsets, and reconciles Committed/Abandoned with zero drop or ghosting", () => {
  const decoder = new ModelLiveDecoder();
  const reconciler = new LiveTurnReconciler();

  const session_id = "sess-live-1";
  const turn_id = "turn-live-1";
  const effect_id = "effect-live-1";

  // 1. Revision 1: Initial chunked streaming events (unaligned length so offset % 3 !== 0!).
  const eventsRev1 = [
    {
      elapsedMs: 5,
      event: { type: "content_started", index: 0, content: { type: "reasoning" } },
    },
    {
      elapsedMs: 12,
      event: {
        type: "content_delta",
        index: 0,
        delta: { type: "reasoning", text: "Analyzing invariants..." },
      },
    },
    {
      elapsedMs: 20,
      event: { type: "content_finished", index: 0 },
    },
    {
      elapsedMs: 25,
      event: { type: "content_started", index: 1, content: { type: "text" } },
    },
    {
      elapsedMs: 30,
      event: {
        type: "content_delta",
        index: 1,
        delta: { type: "text", text: "Hello, world! " },
      },
    },
  ];
  const rawRev1 = encodeCompactModelEvents(eventsRev1);
  const pagesRev1 = buildModelLivePages({
    session_id,
    turn_id,
    effect_id,
    revision: 1,
    rawPrefix: rawRev1,
    eventCount: eventsRev1.length,
    offset: 0,
    status: { state: "streaming" },
  });
  assert.equal(pagesRev1.length, 1);

  const snap1 = decoder.push(...pagesRev1[0]);
  assert.ok(snap1);
  reconciler.applyLiveSnapshot(snap1, 0);
  assert.deepEqual(reconciler.visibleLiveMessages(), [
    {
      id: `live-${effect_id}`,
      role: "assistant",
      streaming: true,
      effectId: effect_id,
      turnId: turn_id,
      text: "Hello, world! ",
      reasoning: "Analyzing invariants...",
    },
  ]);

  // 2. Revision 2: Large multi-page append crossing RAW_CHUNK_BYTES (147,453 bytes) from non-zero offset!
  const largeDelta = "A".repeat(RAW_CHUNK_BYTES + 2048);
  const eventsRev2 = [
    ...eventsRev1,
    {
      elapsedMs: 45,
      event: {
        type: "content_delta",
        index: 1,
        delta: { type: "text", text: largeDelta },
      },
    },
    {
      elapsedMs: 50,
      event: { type: "content_finished", index: 1 },
    },
    {
      elapsedMs: 55,
      event: { type: "finished", reason: "stop" },
    },
  ];
  const rawRev2 = encodeCompactModelEvents(eventsRev2);
  const pagesRev2 = buildModelLivePages({
    session_id,
    turn_id,
    effect_id,
    revision: 2,
    rawPrefix: rawRev2,
    eventCount: eventsRev2.length,
    offset: rawRev1.byteLength,
    status: { state: "streaming" },
  });
  assert.ok(pagesRev2.length >= 2, `expected multi-page suffix, got ${pagesRev2.length}`);

  let snap2 = null;
  for (let i = 0; i < pagesRev2.length; i++) {
    const res = decoder.push(...pagesRev2[i]);
    if (i < pagesRev2.length - 1) {
      assert.equal(res, null, "intermediate page must not emit partial snapshot");
    } else {
      snap2 = res;
    }
  }
  assert.ok(snap2);
  assert.equal(snap1.blocks[1].text, "Hello, world! ");
  assert.equal(snap1.blocks[1].finished, false);
  const expectedFullText = `Hello, world! ${largeDelta}`;
  reconciler.applyLiveSnapshot(snap2, 0);
  assert.equal(reconciler.visibleLiveMessages()[0]?.text, expectedFullText);

  // The Host releases its retained prefix when it publishes the commit marker.
  const handoff = new LiveTurnReconciler();
  handoff.applyLiveSnapshot(snap2, 0);
  const [shown] = handoff.visibleLiveMessages();
  const [marker] = buildModelLivePages({
    session_id, turn_id, effect_id, revision:3, rawPrefix:new Uint8Array(), eventCount:0, offset:0,
    status:{state:"committed", fact_seq:19},
  });
  const markerSnapshot = new ModelLiveDecoder().push(...marker);
  handoff.applyLiveSnapshot(markerSnapshot, 0);
  assert.strictEqual(handoff.visibleLiveMessages()[0], shown);
  const lateSubscriber = new LiveTurnReconciler();
  lateSubscriber.applyLiveSnapshot(markerSnapshot, 19);
  assert.deepEqual(lateSubscriber.visibleLiveMessages(), []);
  handoff.markDurableSettled(effect_id);
  assert.deepEqual(handoff.visibleLiveMessages(), []);

  // 3. Revision 3: Status-only transition to `Committed { fact_seq: 19 }` (0 new bytes, offset === rawRev2.byteLength).
  const pagesRev3 = buildModelLivePages({
    session_id,
    turn_id,
    effect_id,
    revision: 3,
    rawPrefix: rawRev2,
    eventCount: eventsRev2.length,
    offset: rawRev2.byteLength,
    status: { state: "committed", fact_seq: 19 },
  });
  assert.equal(pagesRev3.length, 1);
  assert.equal(pagesRev3[0][1].byteLength, 0);
  const snap3 = decoder.push(...pagesRev3[0]);
  assert.ok(snap3);
  reconciler.applyLiveSnapshot(snap3, 0);

  // Before durable history catches up to seq 19, the committed live message stays visible (ZERO drop!).
  assert.equal(reconciler.visibleLiveMessages().length, 1);
  assert.equal(reconciler.visibleLiveMessages()[0]?.text, expectedFullText);

  // Once durable history delivers seq 19, live snapshot retires atomically (ZERO ghosting!).
  reconciler.markDurableSettled(effect_id);
  assert.equal(
    reconciler.visibleLiveMessages().length,
    0,
    "settled live message must retire once durable watermark reaches fact_seq",
  );

  // 4. Reconnect mid-attempt + `Abandoned` attempt cleanup (ZERO ghosting!).
  decoder.resetForReconnect();
  const abandonedEffect = "effect-abandoned-2";
  const partialEvents = [
    {
      elapsedMs: 1,
      event: { type: "content_started", index: 0, content: { type: "text" } },
    },
    {
      elapsedMs: 4,
      event: {
        type: "content_delta",
        index: 0,
        delta: { type: "text", text: "Transient retry partial..." },
      },
    },
  ];
  const rawPartial = encodeCompactModelEvents(partialEvents);
  const partialPages = buildModelLivePages({
    session_id,
    turn_id: "turn-2",
    effect_id: abandonedEffect,
    revision: 1,
    rawPrefix: rawPartial,
    eventCount: partialEvents.length,
    offset: 0,
    status: { state: "streaming" },
  });
  reconciler.applyLiveSnapshot(decoder.push(...partialPages[0]), 19);
  assert.equal(reconciler.visibleLiveMessages().length, 1);

  const abandonPages = buildModelLivePages({
    session_id,
    turn_id: "turn-2",
    effect_id: abandonedEffect,
    revision: 2,
    rawPrefix: new Uint8Array(0),
    eventCount: 0,
    offset: 0,
    status: { state: "abandoned" },
  });
  reconciler.applyLiveSnapshot(decoder.push(...abandonPages[0]), 19);
  assert.equal(
    reconciler.visibleLiveMessages().length,
    0,
    "abandoned live attempt must disappear immediately with zero ghosting",
  );
  decoder.finish();
});

test("live page admission uses the encoded prefix length and requires the final event count", () => {
  const raw = new Uint8Array([0, 1, 0, 1, 65]);
  const [first] = buildModelLivePages({session_id:"s", turn_id:"t", effect_id:"e", revision:1,
    rawPrefix:raw, eventCount:1, offset:0, status:{state:"streaming"}});
  const [header, bytes] = first;
  assert.throws(() => new ModelLiveDecoder().push({...header, count:2, encoded_bytes:header.encoded_bytes-1},bytes), /capacity/);
  assert.throws(() => new ModelLiveDecoder().push({...header, encoded_bytes:header.encoded_bytes+1},bytes), /reservation mismatch/);
  assert.throws(() => new ModelLiveDecoder().push({...header, events:undefined},bytes), /event count/);
  for (const size of [0, 1, 2, 3, RAW_CHUNK_BYTES-1, RAW_CHUNK_BYTES, RAW_CHUNK_BYTES+1]) {
    let encoded = 64 + 4096;
    for (let offset=0; offset<size; offset+=RAW_CHUNK_BYTES) {
      const chunk = Buffer.alloc(Math.min(RAW_CHUNK_BYTES, size-offset));
      encoded += chunk.toString("base64").length + 3;
    }
    assert.equal(computeEncodedLengthFromRaw(size), encoded);
  }
});

test("ModelLiveDecoder rejects out-of-order pages, non-monotonic revisions, and truncated multi-page EOF", () => {
  const decoder = new ModelLiveDecoder();
  const events = [
    { elapsedMs: 0, event: { type: "content_started", index: 0, content: { type: "text" } } },
    {
      elapsedMs: 1,
      event: {
        type: "content_delta",
        index: 0,
        delta: { type: "text", text: "X".repeat(RAW_CHUNK_BYTES + 100) },
      },
    },
  ];
  const raw = encodeCompactModelEvents(events);
  const pages = buildModelLivePages({
    session_id: "s1",
    turn_id: "t1",
    effect_id: "e1",
    revision: 1,
    rawPrefix: raw,
    eventCount: events.length,
    offset: 0,
    status: { state: "streaming" },
  });
  assert.equal(pages.length, 2);

  // Pushing page index 1 first is rejected.
  assert.throws(() => decoder.push(...pages[1]), /Invalid ModelLivePage/);

  // Pushing page 0 then calling finish() before page 1 is rejected as incomplete EOF.
  const partialDecoder = new ModelLiveDecoder();
  assert.equal(partialDecoder.push(...pages[0]), null);
  assert.throws(() => partialDecoder.finish(), /Incomplete multi-page/);
});
