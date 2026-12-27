import assert from "node:assert/strict";
import test from "node:test";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { WorkbenchController } from "../src/models/session-store.ts";
import { blockLabel, emptyQueue, queueControl, restoredQueue, submitting } from "../src/models/input-queue.ts";

function accepted(message_id, seq, text = message_id, type = "human") {
  return {type:"message_accepted", seq, message:{source:{type}, message_id, content:[{type:"text",text}]}};
}

test("pending arrivals use durable acceptance order and edits keep the first slot", () => {
  let queue = submitting(submitting(emptyQueue, "a", "A"), "b", "B");
  const apply = record => { queue = queueControl(queue, true, record); };
  const ids = () => queue.items.map(row => row.message_id);
  const optimistic = queue;
  apply(accepted("internal", 1, "", "command"));
  assert.equal(queue, optimistic);
  apply(accepted("peer", 2));
  apply(accepted("b", 3));
  assert.deepEqual(ids(), ["peer", "b", "a"]);
  apply(accepted("a", 4));
  assert.equal(queue.items[1].preview, "B");
  apply({type:"inbox_paused",seq:5});
  apply({type:"message_successor",seq:6,predecessor_id:"peer",successor_id:"edit"});
  apply(accepted("edit", 7, "changed"));
  assert.deepEqual(ids(), ["edit","b","a"]);
  assert.equal(queue.items[0].slot_id, "peer");
  assert.equal(queue.items[0].accepted_control_seq, 7);
  assert.equal(queue.items[0].preview, "changed");
  assert.equal(queue.pausedAt, 7);
  apply({type:"message_discarded", message_id:"a"});
  apply({type:"inbox_resumed"});
  assert.equal(queue.pausedAt, undefined);
  apply({type:"message_claimed", message_id:"b"});
  apply({type:"message_claimed", message_id:"edit"});
  assert.equal(queue, emptyQueue);
  assert.deepEqual(optimistic.items.map(row => row.accepted_control_seq), [0, 0]);
});

test("snapshot entries are not duplicated on a submission retry", () => {
  const queue = restoredQueue([{slot_id:"slot",slot_seq:2,message_id:"edit",accepted_control_seq:4}],5);
  assert.equal(submitting(queue, "edit", "again"), queue);
  assert.equal(queueControl(emptyQueue, false, accepted("idle",1)), emptyQueue);
  assert.equal(blockLabel({type:"file",file:{name:"notes.txt"}}), "[notes.txt]");
});

test("resume uses the displayed cut and stale receipts cannot undo another stop", () => {
  let queue = restoredQueue([{message_id:"pending",accepted_control_seq:2}],3);
  const apply = (seq, expected_control_seq) => {
    queue = queueControl(queue, false, {type:"queue_resume_recorded", seq,
      receipt:{expected_control_seq, control_seq:seq}});
  };
  apply(4,3);
  assert.equal(queue.pausedAt, undefined);
  queue = queueControl(queue,false,{type:"inbox_paused",seq:5});
  assert.equal(queue.pausedAt, 5);
  apply(6,3);
  assert.equal(queue.pausedAt, 6);
  queue = queueControl(queue,false,{type:"domain_state_committed",seq:7});
  assert.equal(queue.pausedAt, 7);
  apply(8,7);
  assert.equal(queue.pausedAt, undefined);
  assert.equal(queue.items[0].message_id, "pending");
});

function referenceWorkbench(t, receipt) {
  const captures = [];
  const sent = [];
  const controller = new WorkbenchController({
    connected: true, close() {}, onStatusChange: () => () => {}, subscribe: () => () => {},
    async call(path, req, signal) {
      if (path.includes("/session/conversation-history/")) return {
        target:req.target, body:{entries:[],durable_seq:3,durable_control_seq:4,running:false},
      };
      if (path.endsWith("/session/reference-capture/1/read")) {
        const {promise, resolve, reject} = Promise.withResolvers();
        const source = req.input.session_id;
        captures.push({
          source, signal, reject,
          finish(target = req.target) {
            const body = {
              metadata: {
                source: {kind:"native", binding:{session_id:source}},
                target: {session_id:target}, capture:{kind:"suffix"},
              },
              preview: "Preview of " + source,
            };
            resolve({target:req.target, body});
            return body;
          },
        });
        return promise;
      }
      if (path.includes("/session/submit/")) {
        sent.push(req.input);
        await receipt;
        throw new MuxCallError("outcome_unknown", "disconnected");
      }
      return {body:null};
    },
  });
  t.after(() => controller.dispose());
  return {controller, captures, sent};
}

test("capture reserves a unique place immediately and submits confirmed references in selection order", async t => {
  const {controller, captures, sent} = referenceWorkbench(t);
  await controller.selectSession("target");
  const {references} = controller.store.getSnapshot().draft;
  const pending = ["first", "first", "second", "third", "fourth", "fifth"].map(
    id => controller.captureSessionReference(id, id),
  );
  assert.deepEqual(captures.map(row => row.source), ["first", "second", "third", "fourth"]);
  assert.equal(references.getSnapshot().length, 4);
  assert.deepEqual(await controller.submitPrompt("check"), {restoreText:"check"});
  assert.equal(sent.length, 0);
  const raw = captures.toReversed().map(row => row.finish()).reverse();
  await Promise.all(pending);
  await controller.submitPrompt("check");
  assert.deepEqual(sent[0].content.slice(1).map(row => row.reference), raw);
  assert.deepEqual(references.getSnapshot().map(row => row.raw), raw);
});

test("removal cancels just that reference even when its source is immediately reselected", async t => {
  const {controller, captures} = referenceWorkbench(t);
  await controller.selectSession("target");
  const {references} = controller.store.getSnapshot().draft;
  const stale = controller.captureSessionReference("first", "old");
  controller.removeStagedReference(references.getSnapshot()[0]);
  assert(captures[0].signal.aborted);
  const fresh = controller.captureSessionReference("first", "new");
  captures[0].finish();
  await stale;
  const raw = captures[1].finish();
  await fresh;
  assert.deepEqual(references.getSnapshot().map(ref => ref.label), ["new"]);
  assert.equal(references.getSnapshot()[0].raw, raw);
});

test("unrelated capture replies and late errors cannot change the visible conversation", async t => {
  const {controller, captures} = referenceWorkbench(t);
  await controller.selectSession("target");
  const {draft} = controller.store.getSnapshot();
  const unrelated = controller.captureSessionReference("first", "one");
  captures[0].finish("different");
  await unrelated;
  assert.deepEqual(draft.references.getSnapshot(), []);
  assert.ok(controller.store.getSnapshot().lastError);
  controller.clearError();
  const failed = controller.captureSessionReference("first", "one");
  await controller.selectSession("other");
  captures[1].reject(Error("capture failed"));
  await failed;
  assert.equal(controller.store.getSnapshot().lastError, null);
  assert.deepEqual(controller.store.getSnapshot().draft.references.getSnapshot(), []);
  await controller.selectSession("target");
  assert.equal(controller.store.getSnapshot().lastError, "capture failed");
  assert.deepEqual(draft.references.getSnapshot(), []);
});

test("failed sends keep newer captures and let the user resolve excess choices", async t => {
  const receipt = Promise.withResolvers();
  const {controller, captures, sent} = referenceWorkbench(t, receipt.promise);
  await controller.selectSession("target");
  const {references} = controller.store.getSnapshot().draft;
  for (const id of ["one", "two", "three", "four"]) {
    const read = controller.captureSessionReference(id, id);
    captures.at(-1).finish();
    await read;
  }

  const submitted = controller.submitPrompt("read");
  const recent = controller.captureSessionReference("one", "updated");
  const extra = controller.captureSessionReference("five", "five");
  receipt.resolve();
  await submitted;
  const latest = captures[4].finish();
  captures[5].finish();
  await Promise.all([recent, extra]);
  assert.deepEqual(references.getSnapshot().map(ref => ref.label), ["two", "three", "four", "updated", "five"]);
  assert.deepEqual(await controller.submitPrompt("read"), {restoreText:"read"});
  assert.equal(sent.length, 1);
  controller.removeStagedReference(references.getSnapshot()[0]);
  await controller.submitPrompt("read");
  assert.equal(sent.length, 2);
  assert.equal(sent[1].content.length, 5);
  assert.equal(sent[1].content[3].reference, latest);
});

test("a changed or removed frozen reference cannot replay an uncertain message", async t => {
  const sent = [];
  const controller = new WorkbenchController({
    connected:true, close() {}, onStatusChange:() => () => {}, subscribe:() => () => {},
    async call(path, req) {
      if (path.includes("/session/conversation-history/")) return {
        target:req.target, body:{entries:[],durable_seq:3,durable_control_seq:4,running:true},
      };
      if (path.includes("/session/submit/")) {
        sent.push(req.input);
        throw new MuxCallError("outcome_unknown", "disconnected");
      }
      return {body:null};
    },
  });
  t.after(() => controller.dispose());
  await controller.selectSession("session");
  const {references} = controller.store.getSnapshot().draft;
  const ref = name => ({sourceSessionId:name,label:name,raw:{preview:name}});
  const a = ref("a"), b = ref("b");
  references.setState([a]);
  await controller.submitPrompt("check");
  assert.deepEqual(references.getSnapshot(), [a]);
  assert.equal(controller.store.getSnapshot().queue, emptyQueue);
  await controller.submitPrompt("check");
  assert.equal(sent[0], sent[1]);
  references.setState([b]);
  await controller.submitPrompt("check");
  assert.notEqual(sent[2].message_id, sent[1].message_id);
  assert.equal(sent[2].content[1].reference, b.raw);
  references.setState([]);
  await controller.submitPrompt("check");
  assert.notEqual(sent[3].message_id, sent[2].message_id);
  assert.deepEqual(sent[3].content, [{kind:"text",text:"check"}]);
});
