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
  apply({type:"inbox_paused"});
  apply({type:"message_successor",predecessor_id:"peer",successor_id:"edit"});
  apply(accepted("edit", 7, "changed"));
  assert.deepEqual(ids(), ["edit","b","a"]);
  assert.equal(queue.items[0].slot_id, "peer");
  assert.equal(queue.items[0].accepted_control_seq, 7);
  assert.equal(queue.items[0].preview, "changed");
  assert.equal(queue.paused, true);
  apply({type:"message_discarded", message_id:"a"});
  apply({type:"inbox_resumed"});
  assert.equal(queue.paused, false);
  apply({type:"message_claimed", message_id:"b"});
  apply({type:"message_claimed", message_id:"edit"});
  assert.equal(queue, emptyQueue);
  assert.deepEqual(optimistic.items.map(row => row.accepted_control_seq), [0, 0]);
});

test("snapshot entries are not duplicated on a submission retry", () => {
  const queue = restoredQueue([{slot_id:"slot",slot_seq:2,message_id:"edit",accepted_control_seq:4}],true);
  assert.equal(submitting(queue, "edit", "again"), queue);
  assert.equal(queueControl(emptyQueue, false, accepted("idle",1)), emptyQueue);
  assert.equal(blockLabel({type:"file",file:{name:"notes.txt"}}), "[notes.txt]");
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
  const ref = name => ({id:name,sourceSessionId:name,label:name,raw:{preview:name}});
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
