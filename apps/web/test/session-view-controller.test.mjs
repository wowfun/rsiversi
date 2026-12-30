import assert from "node:assert/strict";
import test from "node:test";

import { WorkbenchController } from "../src/models/session-store.ts";
import { mockUpload } from "./upload-fixture.mjs";

const flush = () => new Promise(resolve => setImmediate(resolve));
const child = sessionId => ({sessionId, parentId:"parent", continuable:true});
const waiting = request => ({request, deadline_ms:null});
const approval = owner => waiting({id:"same",subject:{session_id:owner,turn_id:"t",effect_id:"e"}});
const question = (session_id,turn_id="t") => waiting({session_id,turn_id,id:"q",questions:[{id:"c",prompt:"Color?"}]});
function history(target, seq = 1) {
  return {target,body:{is_root:!target.startsWith("child"),durable_seq:seq,durable_control_seq:seq + 10,
    entries:[{role:"user",turn_id:"t",fact_seq:seq,text:"Initial " + target}]}};
}

function setup(call) {
  const listeners = new Map();
  const requests = [];
  const signals = [];
  function stream(target,name) {
    const listener = listeners.get(target + "/" + name);
    assert(listener, "No subscription for " + target + "/" + name);
    return listener;
  }
  const controller = new WorkbenchController({
    connected:true, onStatusChange:() => () => {}, close() {},
    bootstrapIdentity:async () => ({hostEpoch:"fixture",deviceId:"device"}),
    subscribe(path,req,handlers) {
      const key = req.target + "/" + path.split("/").at(-3);
      assert(!listeners.has(key), "Duplicate subscription for " + key);
      listeners.set(key,{...handlers,input:req.input});
      return () => { assert(listeners.delete(key)); };
    },
    async call(path,req,signal) {
      const op = path.split("/").at(-3);
      if (signal) signals.push(signal);
      requests.push({op,...req});
      const response = call?.(op,req,signal);
      if (response !== undefined) return response;
      return op === "conversation-history" ? history(req.target) : {target:req.target,body:[]};
    },
  });
  return {controller,stream,listeners,requests,signals};
}

test("a confirmed rule uses the open child cursor and clears only its own stale warning", async t => {
  let reply = "changed";
  const {controller,requests} = setup((op, {target,input}) => {
    if (op === "answer-and-remember") return {target,body:{status:reply,control_seq:input.control_seq+1}};
  });
  t.after(() => controller.dispose());
  await controller.selectSession("parent");
  const childView = controller.openSessionView("parent",child("childA"));
  await flush();
  controller.hostOwner.setState(true);
  const save = (id,digest) => controller.answerApproval({subject:{session_id:"childA"},id,
    review:{can_remember:true,request_sha256:digest.repeat(64)}},false,true);
  const errors = () => controller.store.getSnapshot().lastError;
  const start = requests.length;
  assert(await save("one","a"));
  const warning = errors();
  assert(warning);
  reply = "saved";
  assert(await save("other","b"));
  assert.equal(errors(),warning);
  assert(await save("again","a"));
  assert.equal(errors(),null);
  assert.deepEqual(requests.slice(start).map(r=>[r.op,r.target,r.input.control_seq]),[
    ["answer-and-remember","childA",11],["answer-and-remember","childA",11],["answer-and-remember","childA",12],
  ]);
  assert.deepEqual(childView.commandRevision,{kind:"durable",control_seq:13});
  reply = "failed";
  assert(await save("two","a"));
  reply = "saved";
  const pending = save("retry","a");
  controller.store.setState(s=>({...s,lastError:"Another upload failed"}));
  assert(await pending);
  assert.equal(errors(),"Another upload failed");
});

test("a side reply settles in the reopened editor or releases the inactive draft", async t => {
  for (const outcome of ["accepted","failed","closed"]) {
    const pending = Promise.withResolvers();
    const {controller,requests} = setup(op => op === "submit" ? pending.promise : undefined);
    t.after(() => controller.dispose());
    const open = async () => {
      const view = controller.openSessionView("parent",child("childA"));
      await flush();
      return view;
    };
    const first = await open();
    const {draft} = first.store.getSnapshot();
    draft.messageModel = {deployment:"lab",model:"reasoner"};
    first.dispose();
    assert.equal(controller.hasUnsentDrafts(),false);
    const sending = await open();
    assert.ok(sending.store.getSnapshot().draft === draft);
    draft.text = "Check the notes";
    const result = sending.send();
    sending.dispose();
    assert.equal(controller.hasUnsentDrafts(),true);
    const current = outcome === "closed" ? null : await open();
    if (outcome === "accepted") current.setError(new Error("Newer error"));
    const changes = [];
    current?.store.subscribe(() => {
      const {draft,lastError} = current.store.getSnapshot();
      changes.push([draft.submitting,draft.text,draft.messageModel?.model,lastError]);
    });
    if (outcome === "failed") pending.reject(new Error("Rejected"));
    else pending.resolve({});
    assert.equal(await result,outcome !== "failed");
    assert.equal(requests.filter(call => call.op === "submit").length,1);
    if (outcome === "closed") assert.ok((await open()).store.getSnapshot().draft !== draft);
    else assert.deepEqual(changes,outcome === "failed"
      ? [[0,"Check the notes","reasoner","Rejected"]] : [[0,"",undefined,"Newer error"]]);
    assert.equal(controller.hasUnsentDrafts(),outcome === "failed");
  }
});

test("disposal cancels files awaiting identity or resuming from the upload queue", async t => {
  const sent = [];
  mockUpload(t, (_, {body}) => {
    sent.push(body.name);
    return Response.json({id:"a".repeat(64),name:body.name,bytes:body.size});
  });
  const file = name => new File(["abc"],name);
  const lookup = setup().controller;
  const pending = lookup.attachFile(file("lookup"));
  lookup.dispose();

  const active = setup().controller;
  const transfers = ["one","two","queued"].map(name => active.attachFile(file(name)));
  // The first receipt hands its slot to the queued file before updating the draft.
  const stop = active.store.getSnapshot().draft.media.subscribe(() => {
    stop();
    active.dispose();
  });
  const results = await Promise.all([pending,...transfers]);
  assert.deepEqual(sent,["one","two"]);
  assert.deepEqual(results.map(file => file?.name ?? null),[null,"one","two",null]);
});

test("the main and side composers share upload slots without redirecting waiting files", async t => {
  const requests = [];
  mockUpload(t, (_, {headers,body}) => {
    const response = Promise.withResolvers();
    const receipt = {id:"a".repeat(64),name:body.name,bytes:body.size};
    requests.push({
      target:headers["x-rsi-session-id"], name:body.name,
      finish:() => response.resolve(Response.json(receipt)),
    });
    return response.promise;
  });
  const {controller} = setup();
  await controller.selectSession("parent");
  const side = controller.openSessionView("parent",child("childA"));
  await flush();
  const file = name => new File(["abc"],name);
  controller.attachFiles([file("one"),file("two")]);
  const removed = side.attachFile(file("removed"));
  const next = side.attachFile(file("next"));
  const waiting = controller.attachFile(file("waiting"));
  await flush();
  assert.deepEqual(requests.map(r => [r.target,r.name]),[["parent","one"],["parent","two"]]);
  const media = side.store.getSnapshot().draft.media;
  side.removePendingAttachment(media.getSnapshot().files[0]);
  assert.equal(await removed,null);
  assert.equal(media.getSnapshot().uploading,1);
  await controller.selectSession("other");
  requests[1].finish();
  await flush();
  assert.equal(requests.length,3);
  assert.equal(requests[2].target,"childA");
  assert.equal(requests[2].name,"next");
  controller.dispose();
  assert.equal(await waiting,null);
  requests[0].finish();
  requests[2].finish();
  assert.equal((await next).name,"next");
  assert.equal(requests.length,3);
});

test("hidden replies defer only content, including a queued paint, until reveal or settlement", async t => {
  const {controller,stream} = setup();
  const target = "childA";
  const side = controller.openSessionView("parent",child(target));
  await flush();
  const observe = stream(target,"surface-observe").onItem;
  const original = globalThis.window;
  let frames = 0;
  globalThis.window = Object.assign(new EventTarget(), {
    requestAnimationFrame() { return frames++; },
    cancelAnimationFrame() { frames--; },
  });
  t.after(() => {
    controller.dispose();
    if (original === undefined) delete globalThis.window;
    else globalThis.window = original;
  });
  const append = n => observe({source:"model",target,body:{
    session_id:target,turn_id:"t",effect_id:"e",purpose:"conversation",revision:n,index:0,
    count:1,offset:n-1,events:n,encoded_bytes:4200+100*n,status:{state:"streaming"},after_seq:n===1?1:undefined,
    records:[{k:"text",i:0,t0:n,s:[String(n)]}],
  }},new Uint8Array());
  const state = side.store.getSnapshot;
  side.setLiveVisible(false);
  append(1);
  assert(state().activeSessionRunning);
  side.setLiveVisible(true);
  append(2);
  assert.equal(frames,1);
  side.setLiveVisible(false);
  assert.equal(frames,0);
  assert.equal(state().liveEntries[0].text,"1");
  assert(state().activeSessionRunning);
  const hidden = state();
  append(3);
  assert.equal(frames,0);
  assert.equal(state(),hidden);
  side.setLiveVisible(true);
  assert.equal(state().liveEntries[0].text,"123");
  side.setLiveVisible(false);
  append(4);
  observe({source:"history",target,body:{kind:"fact",fact:{seq:2,type:"turn_terminal",turn_id:"t"}}});
  const settled = state();
  assert.equal(settled.liveEntries[0].text,"1234");
  side.setLiveVisible(true);
  assert.equal(state(),settled);
  side.setLiveVisible(false);
  append(5);
  side.disconnect();
  side.setLiveVisible(true);
  assert.deepEqual(state().liveEntries,[]);
  assert(!state().activeSessionRunning);
});

test("independent side views keep both cursors, live replies, approvals and uploads across main selection", async t => {
  const response = Promise.withResolvers();
  const decision = Promise.withResolvers();
  const sent = [];
  mockUpload(t, (_url, {headers,body}) => {
    sent.push([headers["x-rsi-session-id"],body]);
    return response.promise;
  });
  const {controller,stream,listeners,requests} = setup((op,req) => {
    if (op === "answer-approval") return decision.promise;
    if (op === "answer-question") return {target:req.target,body:true};
    if (op === "conversation-history") return history(req.target, req.target === "childB" ? 9 : 1);
  });
  t.after(() => controller.dispose());
  await controller.selectSession("parent");
  const a = controller.openSessionView("parent",child("childA"));
  const b = controller.openSessionView("parent",child("childB"));
  const root = controller.openSessionView(undefined,"side");
  await flush();
  const before = stream("parent","surface-observe");
  const first = stream("childA","surface-observe");
  assert.deepEqual(first.input,{chat:{fact_seq:1,control_seq:11}});
  assert.deepEqual(stream("childB","surface-observe").input,{chat:{fact_seq:9,control_seq:19}});
  const file = new File(["Hi"],"note.txt");
  const upload = b.attachFile(file);
  b.store.getSnapshot().draft.text = "B only";
  stream("childA","surface-observe").onItem({source:"interactions",target:"childA",body:{
    approvals:[approval("childA"),approval("grandchild")],questions:[],
  }});
  const answering = a.answerApproval(a.store.getSnapshot().approvals[1],true);
  assert.deepEqual(requests.at(-1),{op:"answer-approval",target:"childA",
    input:{id:"same",owner:"grandchild",decision:"allow_once"}});
  await controller.selectSession("other");
  assert(!listeners.has("parent/surface-observe"));
  before.onItem({source:"history",target:"parent",body:{kind:"fact",fact:{seq:99,type:"turn_accepted",text:"stale"}}});
  assert.equal(stream("childA","surface-observe"),first);
  for (const [target,seq] of [["childA",2],["childB",10]]) {
    const observe = stream(target,"surface-observe").onItem;
    observe({source:"history",target,body:{kind:"control",durable_control_seq:seq+10,record:{seq:seq+10}}});
    observe({source:"history",target,body:{kind:"fact",fact:{seq,type:"turn_accepted",turn_id:"t",text:target}}});
    stream(target,"surface-observe").onItem({source:"model",target,body:{
      session_id:target, turn_id:"t",effect_id:"e",purpose:"conversation",revision:1,index:0,offset:0,
      count:1,events:1,encoded_bytes:4200,status:{state:"streaming"},after_seq:seq,
      records:[{k:"text",i:0,t0:0,s:["Reply " + target]}],
    }},new Uint8Array());
  }
  assert.deepEqual([a.factSeq,b.factSeq],[2,10]);
  assert.deepEqual([a.commandRevision.control_seq,b.commandRevision.control_seq],[12,20]);
  assert.equal(a.store.getSnapshot().liveEntries[0].text,"Reply childA");
  assert.equal(b.store.getSnapshot().liveEntries[0].text,"Reply childB");
  assert.throws(() => first.onItem({source:"history",target:"childB",body:{kind:"control",durable_control_seq:500}}),/target/);
  assert.equal(a.commandRevision.control_seq,12);
  assert.throws(() => stream("side","surface-observe").onItem({source:"interactions",
    target:"side",body:{approvals:[],questions:[question("other")]},
  }),/target/);
  stream("side","surface-observe").onItem({source:"interactions",target:"side",body:{approvals:[],questions:[question("side")]}});
  assert.equal(await a.answerQuestion("q",{answers:["Blue"]}),false);
  assert.equal(await root.answerQuestion("q",{answers:["Red"]}),true);
  stream("side","surface-observe").onItem({source:"interactions",target:"side",body:{approvals:[],questions:[question("side")]}});
  assert.deepEqual(root.store.getSnapshot().questions, [], "an answered ask_user stays locked across a stale frame");
  assert.equal(await root.answerQuestion("q",{answers:["Blue"]}),false);
  assert.deepEqual(requests.at(-1),{op:"answer-question",target:"side",input:{id:"q",answer:{answers:["Red"]}}});
  assert.deepEqual(sent,[["childB",file]]);
  const receipt = {id:"9".repeat(64),name:file.name,bytes:file.size};
  response.resolve(Response.json(receipt));
  decision.resolve({target:"childA",body:true});
  assert.equal(await answering,true);
  assert.deepEqual(await upload,receipt);
  assert.deepEqual(a.store.getSnapshot().approvals.map(q => q.subject.session_id),["childA"]);
  assert.deepEqual(b.store.getSnapshot().draft.media.getSnapshot(),{files:[receipt],uploading:0});
  assert.equal(b.store.getSnapshot().draft.text,"B only");
  for (const other of [controller,a,root]) {
    const snap = other.store.getSnapshot();
    assert.equal(snap.draft.text,"");
    assert.deepEqual(snap.draft.media.getSnapshot(),{files:[],uploading:0});
  }
  assert.deepEqual(controller.store.getSnapshot().entries.map(e => e.text),["Initial other"]);
  a.dispose();
  assert(a.signal.aborted);
  assert(!listeners.has("childA/surface-observe"));
  assert(listeners.has("childB/surface-observe"));
  controller.dispose();
  assert.equal(listeners.size,0);
});

test("reattaching a child resolves its access and switcher from one parent read", async t => {
  let allowed = true;
  const {controller,requests} = setup((op, req) => {
    if (op === "agent-subtree") return {target:req.target,body:{session:{},descendants:[
      {parent_session_id:"parent",task_name:"Plan",status:{session_id:"childA"}},
      {parent_session_id:"childA",task_name:"Check",status:{session_id:"childB"},
        execution_owner:allowed ? {kind:"turn_activation"} : undefined},
    ]}};
  });
  t.after(() => controller.dispose());
  const child = controller.openSessionView("parent","childB");
  await flush();
  const {lineage} = child.store.getSnapshot();
  assert.equal(lineage.root,"parent");
  assert.equal(lineage.tree.get("parent")[0].taskName,"Plan");
  assert.ok(lineage.agent === lineage.tree.get("childA")[0]);
  assert.equal(child.writable,true);
  allowed = false;
  await child.refresh();
  assert.equal(child.store.getSnapshot().lineage.agent.continuable,false);
  assert.equal(child.writable,false);
  assert.deepEqual(requests.map(r => r.op),["agent-subtree","conversation-history","agent-subtree","conversation-history"]);
});

test("overlapping refresh cancels stale history, revoked descendants cannot submit, and disposal releases reads", async () => {
  const first = Promise.withResolvers();
  const latest = Promise.withResolvers();
  let reads = 0;
  const {controller,listeners,signals} = setup((op,req) => {
    if (op === "conversation-history" && req.target === "side") return ++reads === 1 ? first.promise : latest.promise;
    if (op === "agent-subtree") return {target:req.target,body:{session:{},descendants:[]}};
  });
  const a = controller.openSessionView(undefined,"side");
  const oldSignal = a.signal;
  const reload = a.refresh();
  assert(oldSignal.aborted);
  latest.resolve(history("side",9));
  first.resolve(history("side",3));
  await reload;
  await flush();
  assert.equal(a.factSeq,9);
  assert.equal(listeners.size,1);
  const removed = controller.openSessionView("parent","child-removed");
  await flush();
  assert.equal(removed.writable,false);
  assert(removed.store.getSnapshot().lastError);
  const readOnly = controller.openSessionView("parent",{...child("child-done"),continuable:false});
  await flush();
  assert.equal(readOnly.store.getSnapshot().historyLoaded,true);
  assert.equal(readOnly.writable,false);
  assert.equal(await readOnly.send(),false);
  controller.dispose();
  assert.equal(listeners.size,0);
  assert(signals.every(signal => signal.aborted));
});

test("one bounded side reading cannot present a partial total or select the parent model", async t => {
  const selected = {deployment:"local",model:"child-model"};
  let target = "childA";
  const {controller,requests} = setup(op => {
    if (op === "metrics") return {target,body:{
      current_model:{selection:{model:selected},availability:{status:"available"}},
      complete:false,summary:{through_seq:100,attempts:1,reported_attempts:1,tokens:{input_tokens:7,output_tokens:8}},
    }};
  });
  t.after(() => controller.dispose());
  await controller.selectSession("parent");
  const before = controller.store.getSnapshot().sessionModelSelection;
  const side = controller.openSessionView("parent",child("childA"));
  await flush();
  assert.deepEqual(await side.readMetrics(side.signal),{
    summary:{sessionId:"childA",incomplete:true},model:selected,
  });
  assert.deepEqual(requests.filter(r=>r.op==="metrics"),[{op:"metrics",target:"childA",input:null}]);
  assert.equal(controller.store.getSnapshot().sessionModelSelection,before);
  target = "parent";
  assert.deepEqual(await side.readMetrics(side.signal),{summary:{sessionId:"childA"},model:undefined});
});

test("feedback on an exact answer follows its originating view, even across parent selection", async t => {
  const receipt = Promise.withResolvers();
  const {controller,requests} = setup((op,{target}) => {
    if (op === "conversation-history") {
      const page = history(target);
      page.body.entries = [{role:"assistant",turn_id:"t",effect_id:"a",text:"Reply",fact_seq:1}];
      return page;
    }
    if (op === "message-feedback") return target === "other" ? receipt.promise : {target,body:null};
    if (op === "change-message-feedback") {
      return {target,body:{status:"saved",current:{version:12,value:{rating:"positive"}}}};
    }
  });
  t.after(() => controller.dispose());
  await controller.selectSession("parent");
  const side = controller.openSessionView("parent",child("childA"));
  await flush();
  const entry = side.store.getSnapshot().entries[0];
  const editor = side.feedbackFor(entry);
  assert.equal(side.feedbackFor({...entry,imported:true}),undefined);
  assert.equal(editor.current(),undefined);
  assert.equal(requests.filter(r=>r.op.includes("feedback")).length,0);
  await controller.selectSession("other");
  assert.equal(await editor.read(),null);
  await editor.change(null,{rating:"positive"});
  assert.deepEqual(requests.filter(r=>r.op.includes("feedback")),[
    {target:"childA",op:"message-feedback",input:1},
    {target:"childA",op:"change-message-feedback",input:{message_seq:1,if_version:null,value:{rating:"positive"}}},
  ]);
  assert.deepEqual(editor.current(),{rating:"positive",version:12});
  const other = controller.primaryView.feedbackFor(controller.store.getSnapshot().entries[0]);
  assert.equal(other.current(),undefined);
  const read = other.read();
  receipt.resolve({target:"childA",body:null});
  await assert.rejects(read);
  assert.equal(other.current(),undefined);
  side.dispose();
  assert(editor.signal.aborted);
  const count = requests.length;
  assert.equal(await editor.change(editor.current(),null),null);
  assert.equal(requests.length,count);
});

test("a delayed question receipt cannot retire the same ID on a later turn", async () => {
  const receipt = Promise.withResolvers();
  const {controller,stream} = setup(op => op === "answer-question" ? receipt.promise : undefined);
  const root = controller.openSessionView(undefined,"side");
  await flush();
  const publish = turn => stream("side","surface-observe").onItem({source:"interactions",target:"side",body:{
    approvals:[],questions:[question("side",turn)],
  }});
  publish("one");
  const request = root.answerQuestion("q",{answers:["Yes"]});
  publish("two");
  receipt.resolve({target:"side",body:true});
  assert.equal(await request,true);
  assert.equal(root.store.getSnapshot().questions[0].turn_id,"two");
  controller.dispose();
});

test("team descriptions are matched by target and revision with bounded positional continuation", async () => {
  const tasks = Array.from({length:19},(_,id) => ({id,revision:id+40,subject:"Ignored"}));
  const {controller,requests} = setup((op,{target,input}) => {
    assert.equal(op,"team-tasks");
    assert(input.length <= 16);
    assert.deepEqual(input[0],{id:input[0].id,revision:input[0].id + 40});
    if (target === "stale") return {target:"other",body:["stale"]};
    if (target === "empty") return {target,body:[]};
    return {target,body:input.slice(0,7).map(({id}) => id % 3 ? String(id) : null)};
  });
  const signal = new AbortController().signal;
  const result = await controller.readTeamTasks("team",tasks,signal);
  assert.deepEqual(result,tasks.map(({id}) => id % 3 ? String(id) : null));
  assert.deepEqual(requests.map(({input}) => input.length),[16,12,5]);
  for (const target of ["stale","empty"]) {
    await assert.rejects(controller.readTeamTasks(target,tasks,signal),/Invalid Team task page/);
  }
  controller.dispose();
});

test("a stopped interaction source resumes a combined feed without polling on every Tool", async t => {
  const {controller,listeners,stream,requests} = setup();
  t.after(() => controller.dispose());
  const side = controller.openSessionView(undefined,"side");
  await flush();
  assert.equal(side.observing,true);
  const {onItem} = stream("side","surface-observe");
  const stopped = source => onItem({source,target:"side",stopped:true});
  stopped("model");
  assert.equal(requests.length,1);
  onItem({source:"interactions",target:"side",body:{approvals:[],questions:[question("side")]}});
  assert.equal(side.store.getSnapshot().questions.length,1);
  stopped("interactions");
  await flush();
  const feed = stream("side","interactions");
  const response = batch("side",2);
  feed.onItem({target:"side",body:{approvals:[],questions:[],response}});
  stopped("interactions");
  assert.equal(side.store.getSnapshot().responseApproval,response);
  assert.deepEqual(side.store.getSnapshot().questions,[]);
  assert.equal(requests.length,1);
  onItem({source:"history",target:"side",body:{kind:"control",durable_control_seq:12,record:{seq:12}}});
  assert.equal(side.commandRevision.control_seq,12);
  assert.equal(side.observing,true);
  stopped("history");
  assert.equal(side.observing,false);
  assert(side.store.getSnapshot().lastError);
  assert.equal(listeners.size,2);
  side.dispose();
  assert.equal(listeners.size,0);
});

function batch(session_id,claim_id) {
  return waiting({session_id,claim_id,source_model_effect_id:"model",turn_id:"t",
    calls:[{name:"read",arguments:{path:"file"}},{name:"write",arguments:{path:"new",content:"a"}}]});
}

test("only the current batch can be answered and its delayed receipt cannot retire its replacement",async t => {
  const first = Promise.withResolvers();
  const {controller,requests,stream} = setup((op,{target,input}) => {
    if (op === "answer-response") return input.allow ? first.promise : {target,body:true};
  });
  t.after(() => controller.dispose());
  const side = controller.openSessionView("parent",child("childA"));
  await flush();
  const channel = stream("childA","surface-observe");
  const publish = response => channel.onItem({target:"childA",source:"interactions",
    body:{approvals:[],questions:[],response}});
  assert.throws(() => publish(batch("other",1)),/target mismatch/);
  const one = batch("childA",1), two = batch("childA",2);
  publish(one);
  const allow = side.answerResponse(one,true);
  publish(two);
  first.resolve({target:"childA",body:true});
  assert.equal(await allow,true);
  assert.equal(side.store.getSnapshot().responseApproval,two);
  assert.equal(await side.answerResponse(one,true),false);
  assert.equal(await side.answerResponse(two,false),true);
  assert.equal(side.store.getSnapshot().responseApproval,undefined);
  assert.deepEqual(requests.filter(r=>r.op === "answer-response"),[true,false].map((allow,i)=>({
    op:"answer-response",target:"childA",input:{source_model_effect_id:"model",claim_id:i+1,allow}
  })));
  publish(two);
  side.disconnect();
  assert.equal(side.store.getSnapshot().responseApproval,undefined);
  assert.equal(await side.answerResponse(two,true),false);
});

test("a retired queue editor appends unsent text only to the originating Session draft", async t => {
  const {controller} = setup();
  t.after(() => controller.dispose());
  await controller.selectSession("a");
  controller.store.getSnapshot().draft.text = "A";
  await controller.selectSession("b");
  assert.equal(controller.rescueQueueDraft("a","edited A"),undefined);
  assert.equal(controller.store.getSnapshot().draft.text,"");
  assert.equal(controller.rescueQueueDraft("b","edited B"),"edited B");
  await controller.selectSession("a");
  assert.equal(controller.store.getSnapshot().draft.text,"A\n\nedited A");
  await controller.selectSession("b");
  assert.equal(controller.store.getSnapshot().draft.text,"edited B");
});


test("review shields follow response effects through live intents, rejections, restart and historical cuts",async t => {
  const badge = {source:"m",decision:"allowed",fact_anchor:1};
  const rejection = {type:"auto_review",code:"AUTO_REVIEW_STOPPED",reason:"Another proposed call was denied."};
  const {controller,stream} = setup((op,{target,input}) => {
    if (op !== "conversation-history" || target === "side") return;
    return {target,body:{is_root:true,durable_seq:7,durable_control_seq:2,...(input.before ?
      {entries:[],reviews:[badge],unmatched_tool_intents:[{turn_id:"t",intent_seq:2,effect_id:"one",
        review:"allowed",name:"write"}]} : {entries:[
        {role:"tool",turn_id:"t",effect_id:"one",fact_seq:3,text:""},
        {role:"tool",turn_id:"t",effect_id:"two",intent_seq:4,fact_seq:5,text:"",review:"allowed"},
        {role:"tool",turn_id:"t",effect_id:"three",fact_seq:7,review_failure:rejection.code,is_error:true,text:rejection.reason},
      ],next_before_seq:3})}};
  });
  t.after(()=>controller.dispose());
  const view = controller.openSessionView(undefined,"side");
  await flush();
  const send = body => stream("side","surface-observe").onItem({source:"history",target:"side",body});
  const fact = (seq,type,fields) => send({kind:"fact",fact:{seq,type,turn_id:"t",...fields}});
  fact(2,"turn_accepted",{text:"edit"});
  send({kind:"control",durable_control_seq:14,fact_cursor:2,record:{type:"domain_state_committed",
    commit:{source:{type:"auto_review"},updates:[{snapshot:{state:{outcome:{badge}}}}]}}});
  const origin = {kind:"model",effect_id:"m"};
  fact(3,"tool_intent",{effect_id:"one",name:"write",origin});
  assert.equal(view.store.getSnapshot().liveEntries[0].review,"allowed");
  fact(4,"tool_result",{effect_id:"one",name:"write"});
  fact(5,"tool_intent",{effect_id:"two",name:"write",origin:{kind:"model",effect_id:"different"}});
  fact(6,"tool_result",{effect_id:"two",name:"write"});
  fact(7,"tool_rejected",{effect_id:"three",name:"bash",origin,rejection});
  const entries = view.store.getSnapshot().entries;
  assert.equal(entries.at(-3).review,"allowed");
  assert.equal(entries.at(-2).review,undefined);
  assert.equal(entries.at(-1).review,rejection.code);
  assert.equal(entries.at(-1).isError,true);
  assert.equal(entries.at(-1).text,rejection.reason);

  const history = controller.openSessionView(undefined,"old");
  await flush();
  assert.equal(history.store.getSnapshot().entries.at(-1).review,rejection.code);
  assert.equal(history.store.getSnapshot().entries.at(1).review,"allowed");
  await history.loadEarlierHistory();
  for (const index of [0,1]) assert.equal(history.store.getSnapshot().entries.at(index).review,"allowed");
});
