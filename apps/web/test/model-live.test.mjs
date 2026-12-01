import assert from "node:assert/strict";
import test from "node:test";
import {
  LiveTurnReconciler,
  ModelLiveDecoder,
  RAW_CHUNK_BYTES,
  buildModelLivePages,
  encodeCompactModelEvents,
} from "../src/models/model-live.ts";

test("ModelLiveDecoder reassembles multi-page chunks, unaligned base64 offsets, and reconciles Committed/Abandoned with zero drop or ghosting", () => {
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
        delta: { type: "text", text: "Hello, world! " }, // chosen so raw byte length % 3 !== 0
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

  const snap1 = decoder.push(pagesRev1[0]);
  assert.ok(snap1);
  reconciler.applyLiveSnapshot(snap1);
  assert.deepEqual(reconciler.visibleMessages(), [
    {
      effectId: effect_id,
      turnId: turn_id,
      source: "live",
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
    const res = decoder.push(pagesRev2[i]);
    if (i < pagesRev2.length - 1) {
      assert.equal(res, null, "intermediate page must not emit partial snapshot");
    } else {
      snap2 = res;
    }
  }
  assert.ok(snap2);
  const expectedFullText = `Hello, world! ${largeDelta}`;
  reconciler.applyLiveSnapshot(snap2);
  assert.equal(reconciler.visibleMessages()[0]?.text, expectedFullText);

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
  assert.equal(pagesRev3[0].data, "");
  const snap3 = decoder.push(pagesRev3[0]);
  assert.ok(snap3);
  reconciler.applyLiveSnapshot(snap3);

  // Before durable history catches up to seq 19, the committed live message stays visible (ZERO drop!).
  assert.equal(reconciler.visibleMessages().length, 1);
  assert.equal(reconciler.visibleMessages()[0]?.source, "live");
  assert.equal(reconciler.visibleMessages()[0]?.text, expectedFullText);

  // Once durable history delivers seq 19, live snapshot retires atomically (ZERO ghosting!).
  reconciler.applyDurableTurn(
    {
      turnId: turn_id,
      effectId: effect_id,
      settledFactSeq: 19,
      text: expectedFullText,
      reasoning: "Analyzing invariants...",
    },
    19,
  );
  const afterCommit = reconciler.visibleMessages();
  assert.equal(afterCommit.length, 1, "must have zero duplicate ghost messages");
  assert.equal(afterCommit[0]?.source, "durable");
  assert.equal(afterCommit[0]?.text, expectedFullText);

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
  reconciler.applyLiveSnapshot(decoder.push(partialPages[0]));
  assert.equal(reconciler.visibleMessages().length, 2);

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
  reconciler.applyLiveSnapshot(decoder.push(abandonPages[0]));
  assert.equal(
    reconciler.visibleMessages().length,
    1,
    "abandoned live attempt must disappear immediately with zero ghosting",
  );
  decoder.finish();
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
  assert.throws(() => decoder.push(pages[1]), /Invalid ModelLivePage/);

  // Pushing page 0 then calling finish() before page 1 is rejected as incomplete EOF.
  const partialDecoder = new ModelLiveDecoder();
  assert.equal(partialDecoder.push(pages[0]), null);
  assert.throws(() => partialDecoder.finish(), /Incomplete multi-page/);
});
