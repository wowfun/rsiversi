import assert from "node:assert/strict";
import test from "node:test";
import { MuxCallError } from "../src/kernel/mux-client.ts";
import { WorkbenchController } from "../src/models/session-store.ts";
import { blockLabel, emptyInbox, inboxControl, restoredInbox, submitting } from "../src/models/input-queue.ts";

function accepted(message_id, seq, text = message_id, type = "human") {
  return {type:"message_accepted", seq, target:"next_turn", bound_turn_id:null, message:{source:{type}, message_id, content:[{type:"text",text}]}};
}

test("pending arrivals use durable acceptance order and edits keep the first slot", () => {
  let queue = submitting(submitting(emptyInbox, "a", "A", "queue"), "b", "B", "queue");
  const apply = record => { queue = inboxControl(queue, 8, record); };
  const ids = () => queue.queue.map(row => row.message_id);
  const optimistic = queue;
  apply(accepted("internal", 1, "", "command"));
  assert.equal(queue, optimistic);
  apply(accepted("peer", 2));
  apply(accepted("b", 3));
  assert.deepEqual(ids(), ["peer", "b", "a"]);
  apply(accepted("a", 4));
  assert.equal(queue.queue[1].preview, "B");
  apply({type:"inbox_paused",seq:5});
  apply({type:"message_successor",seq:6,predecessor_id:"peer",successor_id:"edit"});
  apply(accepted("edit", 7, "changed"));
  assert.deepEqual(ids(), ["edit","b","a"]);
  assert.equal(queue.queue[0].slot_id, "peer");
  assert.equal(queue.queue[0].accepted_control_seq, 7);
  assert.equal(queue.queue[0].preview, "changed");
  assert.equal(queue.pausedAt, 7);
  apply({type:"message_discarded", message_id:"a"});
  apply({type:"inbox_resumed"});
  assert.equal(queue.pausedAt, undefined);
  apply({type:"message_claimed", claimed_fact_seq:8, message_id:"b"});
  apply({type:"message_claimed", claimed_fact_seq:8, message_id:"edit"});
  assert.equal(queue, emptyInbox);
  assert.deepEqual(optimistic.queue.map(row => row.accepted_control_seq), [0, 0]);
});

test("snapshot entries are not duplicated on a submission retry", () => {
  const queue = restoredInbox([{slot_id:"slot",slot_seq:2,message_id:"edit",accepted_control_seq:4}],5);
  assert.equal(submitting(queue, "edit", "again", "queue"), queue);
  assert.equal(blockLabel({type:"file",file:{name:"notes.txt"}}), "[notes.txt]");
});

test("resume uses the displayed cut and stale receipts cannot undo another stop", () => {
  let queue = restoredInbox([{message_id:"pending",accepted_control_seq:2}],3);
  const apply = (seq, expected_control_seq) => {
    queue = inboxControl(queue, 0, {type:"queue_resume_recorded", seq,
      receipt:{expected_control_seq, control_seq:seq}});
  };
  apply(4,3);
  assert.equal(queue.pausedAt, undefined);
  queue = inboxControl(queue,0,{type:"inbox_paused",seq:5});
  assert.equal(queue.pausedAt, 5);
  apply(6,3);
  assert.equal(queue.pausedAt, 6);
  queue = inboxControl(queue,0,{type:"domain_state_committed",seq:7});
  assert.equal(queue.pausedAt, 7);
  apply(8,7);
  assert.equal(queue.pausedAt, undefined);
  assert.equal(queue.queue[0].message_id, "pending");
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
  assert.equal(controller.store.getSnapshot().inbox, emptyInbox);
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

test("two clients converge across a steering replacement, promotion, both claim orders and reconnect", async t => {
  const target = "same";
  let snapshot = {entries:[], running:true, durable_control_seq:0, durable_seq:1};
  function client() {
    let publish;
    const controller = new WorkbenchController({
      connected:true, onStatusChange:() => () => {}, close() {},
      async call(path) {
        if (path.includes("/conversation-history/")) return {target, body:snapshot};
        return {body:[]};
      },
      subscribe(path, req, handlers) {
        if (path.includes("/session/surface-observe/")) publish = handlers.onItem;
        return () => {};
      },
    });
    t.after(() => controller.dispose());
    return {
      open:() => { controller.primaryView?.dispose(); return controller.selectSession(target); },
      send:body => publish({source:"history",target,body}),
      state:() => controller.store.getSnapshot(),
    };
  }
  const first = client(), peer = client();
  const both = [first,peer];
  await Promise.all(both.map(c => c.open()));
  const steer = (id,seq) => ({...accepted(id,seq), target:"next_step", bound_turn_id:"one"});
  const control = (record, clients = both) => clients.forEach(c =>
    c.send({kind:"control",durable_control_seq:record.seq,record,fact_cursor:1}));
  const fact = (seq, message_id) => ({kind:"fact",durable_fact_seq:seq,fact:{
    seq, type:"input_message_claimed", turn_id:"two", source:{type:"human",message_id},
    content:[{type:"text",text:message_id}],
  }});
  const check = (clients, queue, steering, admitting, durable) => {
    for (const c of clients) {
      const {entries,inbox} = c.state();
      const ids = slots => slots.map(slot => slot.message_id);
      assert.deepEqual([ids(inbox.queue),ids(inbox.steering),ids(inbox.admitting),entries.map(e => e.text)],
        [queue,steering,admitting,durable]);
    }
  };
  control(steer("original",1));
  control(accepted("peer",2));
  control({type:"message_successor",seq:3,predecessor_id:"original",successor_id:"edit"});
  control(steer("edit",4));
  check(both,["peer"],["edit"],[],[]);
  const pending = [...first.state().inbox.steering,...first.state().inbox.queue].map(({preview,...slot}) => slot);
  snapshot = {...snapshot, pending, durable_control_seq:4};
  await peer.open();
  check(both,["peer"],["edit"],[],[]);
  assert.equal(peer.state().inbox.steering[0].bound_turn_id, "one");
  control({type:"message_promoted",seq:5,message_id:"edit",target:"next_turn",bound_turn_id:null});
  check(both,["edit","peer"],[],[],[]);
  assert.deepEqual(peer.state().inbox.queue.map(s => [s.slot_id,s.slot_seq,s.bound_turn_id]),
    [["original",1,null],["peer",2,null]]);
  const claim = {type:"message_claimed",message_id:"edit",claimed_fact_seq:2,seq:6};
  control(claim,[first]);
  check([first],["peer"],[],["edit"],[]);
  peer.send(fact(2,"edit"));
  check([peer],["peer"],[],[],["edit"]);
  control(claim,[peer]);
  snapshot = {...snapshot, pending:[pending[1]], durable_control_seq:6, durable_seq:2,
    entries:[{role:"user",text:"edit",fact_seq:2,message_id:"edit",turn_id:"two"}]};
  await first.open();
  check(both,["peer"],[],[],["edit"]);
  for (const c of both) c.send(fact(3,"peer"));
  control({type:"message_claimed",message_id:"peer",claimed_fact_seq:3,seq:7});
  check(both,[],[],[],["edit","peer"]);
  for (const c of both) c.send(fact(4,"ahead"));
  control(accepted("ahead",8));
  check(both,[],[],[],["edit","peer","ahead"]);
});

test("only the uncertain retry waits for unsettled inputs", async t => {
  const {controller,sent} = referenceWorkbench(t);
  await controller.selectSession("target");
  await controller.submitPrompt("uncertain");
  controller.store.setState(s => ({...s,inbox:submitting(emptyInbox,"peer","other","steering")}));
  assert.deepEqual(await controller.submitPrompt("uncertain"), {restoreText:"uncertain"});
  assert.equal(sent.length,1);
  await controller.submitPrompt("different");
  assert.equal(sent.length,2);
});

test("a competing turn can leave an idle send queued, paused and editable", async t => {
  const target = "race";
  let publish, input;
  const reply = Promise.withResolvers();
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    async call(path, request) {
      if (path.includes("/conversation-history/")) {
        return {target, body:{entries:[], running:false, durable_control_seq:0, durable_seq:1}};
      }
      if (path.includes("/session/submit/")) {
        input = request.input;
        return reply.promise;
      }
      return {body:[]};
    },
    subscribe(path, req, handlers) {
      if (path.includes("/session/surface-observe/")) publish = handlers.onItem;
      return () => {};
    },
  });
  t.after(() => controller.dispose());
  await controller.selectSession(target);
  const {store} = controller;
  const control = record => publish({source:"history", target,
    body:{kind:"control", durable_control_seq:record.seq, record, fact_cursor:1}});
  const sending = controller.submitPrompt("Local note");
  const local = input.message_id;
  assert.equal(input.delivery, "next_turn");
  assert.deepEqual(store.getSnapshot().inbox.admitting.map(row => row.message_id), [local]);
  control(accepted("peer",1));
  control({type:"message_claimed",seq:2,message_id:"peer",claimed_fact_seq:2});
  control(accepted(local,3,"Local note"));
  reply.resolve({body:{session_id:target,message_id:local}});
  assert.deepEqual(await sending, {});
  control({type:"inbox_paused",seq:4});
  const {inbox} = store.getSnapshot();
  assert.equal(inbox.pausedAt,4);
  assert.deepEqual(inbox.admitting.map(row => row.message_id), ["peer"]);
  assert.deepEqual(inbox.queue.map(row => [row.message_id,row.accepted_control_seq,row.preview]),
    [[local,3,"Local note"]]);
  control({type:"message_successor",seq:5,predecessor_id:local,successor_id:"edit"});
  control(accepted("edit",6,"Revised note"));
  const slots = store.getSnapshot().inbox.queue;
  assert.deepEqual(slots.map(row => [row.slot_id,row.slot_seq,row.message_id,row.preview]),
    [[local,3,"edit","Revised note"]]);
});

test("acceptance replaces the idle echo until a claim enters the conversation", () => {
  const idle = submitting(emptyInbox, "idle", "hello", "admitting");
  const queued = inboxControl(idle, 0, accepted("idle",1));
  assert.deepEqual(queued.admitting, []);
  assert.deepEqual(queued.queue.map(row => row.preview), ["hello"]);
  const claimed = inboxControl(queued, 0, {type:"message_claimed", seq:2, message_id:"idle", claimed_fact_seq:2});
  assert.deepEqual(claimed.queue, []);
  assert.deepEqual(claimed.admitting, queued.queue);
});

test("a side send clears only its own text when an edit comes back during submission", async t => {
  const result = Promise.withResolvers();
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {}, subscribe:() => () => {},
    async call(path, {target}) {
      if (path.includes("/conversation-history/")) {
        return {target, body:{is_root:true, entries:[], running:true, durable_control_seq:2, durable_seq:1}};
      }
      if (path.includes("/submit/")) return result.promise;
      return {body:null};
    },
  });
  t.after(() => controller.dispose());
  const side = controller.openSessionView(undefined,"aside");
  await new Promise(resolve => setImmediate(resolve));
  const {draft} = side.store.getSnapshot();
  draft.text = "  Follow up";
  const pending = side.send();
  controller.rescueSideQueueDraft("aside","    keep indentation");
  controller.rescueSideQueueDraft("aside","other paragraph");
  result.resolve({});
  assert(await pending);
  assert.equal(draft.text,"    keep indentation\n\nother paragraph");
  assert.equal(controller.store.getSnapshot().draft.text,"");
});
