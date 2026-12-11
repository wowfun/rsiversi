import assert from "node:assert/strict";
import test from "node:test";

import { WorkbenchController } from "../src/models/session-store.ts";

function installManualRaf() {
  const prevRaf = globalThis.requestAnimationFrame;
  const prevCancel = globalThis.cancelAnimationFrame;
  let nextId = 1;
  const queue = new Map();
  globalThis.requestAnimationFrame = cb => {
    const id = nextId++;
    queue.set(id, cb);
    return id;
  };
  globalThis.cancelAnimationFrame = id => {
    queue.delete(id);
  };
  return {
    pendingCount: () => queue.size,
    flushAll: async () => {
      const callbacks = Array.from(queue.values());
      queue.clear();
      for (const cb of callbacks) cb(16);
      await new Promise(resolve => setTimeout(resolve, 10));
    },
    restore: () => {
      globalThis.requestAnimationFrame = prevRaf;
      globalThis.cancelAnimationFrame = prevCancel;
    },
  };
}

test("rapid A->B->C session switch aborts superseded history calls and cancels deferred subscriptions", async () => {
  const raf = installManualRaf();
  const signals = new Map();
  const resolvers = new Map();
  const subscriptions = [];
  try {
    const controller = new WorkbenchController({
      connected: true,
      onStatusChange: () => () => {},
      close() {},
      subscribe(path, req) {
        subscriptions.push({ path, req });
        return () => {};
      },
      async call(path, req, signal) {
        if (!path.includes("/session/conversation-history/")) return { body: [] };
        signals.set(req.target, signal);
        const deferred = Promise.withResolvers();
        resolvers.set(req.target, deferred.resolve);
        return deferred.promise;
      },
    });

    const pA = controller.selectSession("sess_a");
    const pB = controller.selectSession("sess_b");
    const pC = controller.selectSession("sess_c");

    assert.equal(signals.get("sess_a")?.aborted, true, "sess_a history call must be aborted");
    assert.equal(signals.get("sess_b")?.aborted, true, "sess_b history call must be aborted");
    assert.equal(signals.get("sess_c")?.aborted, false, "sess_c history call remains active");

    resolvers.get("sess_c")({
      target: "sess_c",
      body: {
        last_terminal_turn: "t-c",
        durable_seq: 42,
        durable_control_seq: 7,
        has_more: false,
        running: false,
        entries: [{ id: "user-41", role: "user", turn_id: "t-c", fact_seq: 41, text: "Final C" }],
      },
    });
    // Late replies from A and B resolve after C.
    resolvers.get("sess_a")({
      target: "sess_a",
      body: {
        durable_seq: 10,
        durable_control_seq: 1,
        has_more: false,
        running: false,
        entries: [{ id: "user-1", role: "user", turn_id: "t-a", fact_seq: 1, text: "Stale A" }],
      },
    });
    resolvers.get("sess_b")({
      target: "sess_b",
      body: {
        durable_seq: 20,
        durable_control_seq: 2,
        has_more: false,
        running: false,
        entries: [{ id: "user-2", role: "user", turn_id: "t-b", fact_seq: 2, text: "Stale B" }],
      },
    });

    await Promise.all([pA, pB, pC]);
    assert.equal(controller.store.getSnapshot().activeSessionId, "sess_c");
    assert.equal(controller.store.getSnapshot().lastTerminalTurn, "t-c");
    assert.deepEqual(
      controller.store.getSnapshot().entries.map(e => e.text),
      ["Final C"],
    );
    assert.equal(subscriptions.length, 0, "live subscriptions stay deferred before first paint");
    assert.equal(raf.pendingCount(), 1);

    await raf.flushAll();
    const observeSubs = subscriptions.filter(s => s.path.includes("/session/observe/"));
    assert.equal(observeSubs.length, 1);
    assert.equal(observeSubs[0].req.target, "sess_c");
    assert.deepEqual(observeSubs[0].req.input, { control_seq: 7, fact_seq: 42 });
    controller.dispose();
  } finally {
    raf.restore();
  }
});

test("post-paint deferred subscriptions replay from snapshot watermarks with single render and support immediate submit/cancel", async () => {
  const raf = installManualRaf();
  const calls = [];
  const streams = [];
  try {
    const controller = new WorkbenchController({
      connected: true,
      onStatusChange: () => () => {},
      close() {},
      subscribe(path, req, handlers) {
        const sub = { path, req, handlers };
        streams.push(sub);
        return () => {};
      },
      async call(path, req) {
        calls.push({ path, req });
        if (path.includes("/session/conversation-history/")) {
          return {
            target: req.target,
            body: {
              durable_seq: 100,
              durable_control_seq: 12,
              has_more: false,
              running: true,
              entries: [
                { id: "user-99", role: "user", turn_id: "turn-10", fact_seq: 99, text: "Question 10" },
              ],
            },
          };
        }
        if (path.includes("/session/cancel/")) return { target: req.target, body: { accepted: true } };
        if (path.includes("/session/submit/")) return { target: req.target, body: { accepted_control_seq: 13 } };
        return { body: [] };
      },
    });

    await controller.selectSession("sess_live");
    // Immediately after first-paint snapshot, history is loaded and subscriptions are deferred.
    assert.equal(controller.store.getSnapshot().historyLoaded, true);
    assert.equal(controller.store.getSnapshot().activeSessionRunning, true);
    assert.equal(streams.length, 0);

    // Immediate cancel right after first paint flushes deferred subscriptions and targets sess_live!
    await controller.cancelActiveTurn();
    const cancelCall = calls.find(c => c.path.includes("/session/cancel/"));
    assert.equal(cancelCall?.req.target, "sess_live");

    const observeSub = streams.find(s => s.path.includes("/session/observe/"));
    assert.ok(observeSub, "deferred subscriptions must flush on immediate user action");
    assert.deepEqual(observeSub.req.input, { control_seq: 12, fact_seq: 100 });

    // Deliver the finishing turn from watermark 101..102 (plus duplicate seq 100 ignored) -> single render!
    const textEvent = {
      seq: 101,
      body: {
        type: "turn_accepted",
        turn_id: "turn-11",
        text: "Arrived in gap",
      },
    };
    observeSub.handlers.onItem({ body: { kind: "fact", durable_fact_seq: 100, fact: { seq: 100, body: { type: "turn_accepted", turn_id: "turn-10", text: "Duplicate" } } } });
    observeSub.handlers.onItem({ body: { kind: "fact", durable_fact_seq: 101, fact: textEvent } });
    observeSub.handlers.onItem({ body: { kind: "fact", durable_fact_seq: 102, fact: { seq: 102, body: { type: "turn_terminal", turn_id: "turn-11" } } } });

    assert.deepEqual(
      controller.store.getSnapshot().entries.map(e => e.text),
      ["Question 10", "Arrived in gap"],
    );
    assert.equal(controller.store.getSnapshot().activeSessionRunning, false);

    assert.equal(controller.store.getSnapshot().lastTerminalTurn, "turn-11");

    // Immediate submit also hits sess_live cleanly.
    await controller.submitPrompt("Follow up after paint");
    const submitCall = calls.find(c => c.path.includes("/session/submit/"));
    assert.equal(submitCall?.req.target, "sess_live");
    controller.dispose();
  } finally {
    raf.restore();
  }
});
