import test from "node:test";
import assert from "node:assert/strict";
import { proposedAction } from "../src/features/conversation/action-cards.ts";
import { assembleConversationTurns, projectFoldedChatItems } from "../src/features/conversation/process-folding.ts";
import { ActionDecisions } from "../src/models/action-decisions.ts";
import { packageOffer, selectedDigest } from "../src/models/package-market.ts";
import { MuxCallError } from "../src/kernel/mux-client.ts";

const proposal = {action:"create_personalized_page", title:" My notes ", brief:" Recent work ",
  details:{slot:"sidebar-right", initialContent:"## Today"}};
const json = JSON.stringify(proposal);
const tick = "\x60\x60\x60";
const offer = "~~~action-card\n" + json + "\n~~~";
const entry = (text, extra = {}) => ({id:"assistant-1",turnId:"t",factSeq:4,role:"assistant",text,...extra});
const card = text => proposedAction(entry(text));
const policy = {viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"};

test("a final proposal leaves single-line prose without a dangling line break", () => {
  for (const fence of [offer, "~~~action-card\n" + json]) {
    const text = "My suggestion\r\n" + fence;
    assert.equal(card(text).visibleText,"My suggestion");
  }
});

test("changing Chat preferences invalidates reused turns without rewriting answers", () => {
  const rows = [entry("tool", {id:"tool", role:"tool"}), entry(offer)];
  const [normal] = assembleConversationTurns(rows);
  assert.ok(normal.card);
  assert.equal(normal.compare, true);
  const [plain] = assembleConversationTurns(rows, rows, false, false);
  assert.equal(plain.card, undefined);
  assert.equal(plain.compare, false);
  const more = [...rows,entry("next", {role:"user",turnId:"t2"})];
  const [again] = assembleConversationTurns(more, rows, true, true);
  assert.equal(again.card.answer, normal.card.answer);
  assert.equal(again.compare, true);
  assert.equal(again.finalAssistantEntry.text, offer);
});

test("only an assistant answer offers an action and Copy retains the exact source", () => {
  for (const extra of [{streaming:true},{isError:true},{role:"user"},{role:"tool"},{previewOnly:true},{imported:"answer"},{factSeq:undefined}]) {
    assert.equal(proposedAction(entry(offer, extra)), undefined);
  }
  for (const bad of [null, {title:""}, {title:" "}, {brief:""}, {details:[]}, {action:10}]) {
    assert.equal(card("~~~action-card\n"+JSON.stringify(bad && {...proposal,...bad})+"\n~~~"), undefined);
  }
  const first = entry("Before\n"+offer+"\nAfter");
  const second = entry(offer, {id:"assistant-2",factSeq:6});
  const turns = assembleConversationTurns([first,second]);
  const display = (enabled, running = false, viewMode = "standard") =>
    projectFoldedChatItems(turns, {...policy,viewMode}, new Map(), {lastTurnRunning:running,canOfferAction:()=>enabled});
  for (const row of display(false)) {
    assert.notEqual(row.kind, "action-card");
    assert.equal(row.displayText, undefined);
  }
  assert.equal(display(true,true).some(row => row.kind === "action-card"), false);
  for (const view of ["standard","verbose","compact"]) {
    const items = display(true,false,view);
    assert.deepEqual(items.filter(x => x.kind === "action-card").map(x => x.card.answer), [4]);
    const answer = items.find(x => x.entry === first);
    assert.equal(answer.displayText, "Before\n\nAfter");
    assert.equal(first.text,"Before\n"+offer+"\nAfter");
    assert.equal(items.find(x => x.entry === second).displayText,undefined);
  }
  assert.equal(display(false).some(row => row.kind === "action-card"),false);
  const folded = projectFoldedChatItems(turns,{...policy,foldedReplies:"final"}, new Map(), {canOfferAction:()=>true});
  assert.equal(folded.some(row => row.entry === first),false);
  assert.deepEqual(folded.filter(row => row.kind === "action-card").map(row => row.card.answer),[4]);
});

test("list, unclosed, CRLF, malformed and nested examples follow Markdown fence boundaries", () => {
  for (const block of ["- "+tick+"ACTION-CARD title\r\n  "+json+"\r\n  "+tick,
    "  1. ~~~~action-card\n     "+json+"\n     ~~~~~", "~~~action-card\n"+json,
    "~~~action-card\ninvalid\n~~~\n"+offer]) {
    const result = card(block);
    assert.equal(result.title,"My notes");
    assert.equal(result.brief,"Recent work");
    assert.deepEqual(result.action,{kind:"page",slot:"sidebar-right",content:"## Today"});
  }
  for (const block of ["    "+offer, offer.split("\n").map(s=>"> "+s).join("\n"),
    tick+"markdown\n"+offer+"\n"+tick, "~~~~\n"+offer+"\n~~~~", offer.replace("card","card-example"),
    tick+"action-card "+tick+"\n"+json+"\n"+tick]) assert.equal(card(block),undefined,block);
  const unknown = card(offer.replace("create_personalized_page","run_shell"));
  assert.equal(unknown.action.kind,"unavailable");
  assert.deepEqual(card(offer.replace(json,JSON.stringify({...proposal,action:"enable_official_plugin",details:{name:" demo "}}))).action,
    {kind:"plugin", name:"demo"});
});

function records() {
  let view = {revision:0,state:{producers:{}}};
  const writes = [];
  let reads = 0;
  return {
    writes, get reads() {return reads;},
    async call(path,{target,input}) {
      assert(target);
      if (path.endsWith("/plugin-records/1/read")) {
        reads++;
        assert.equal(input,null);
        return {target,body:view};
      }
      assert(path.endsWith("/append-plugin-records/1/mutation"));
      assert.equal(input.producer,"rsi.action-cards");
      assert.equal(input.records, undefined);
      writes.push(input);
      if (input.expected_revision !== view.revision) return {target,body:{status:"conflict",view}};
      view = {revision:view.revision+1,state:{producers:{[input.producer]:{checkpoint:input.checkpoint}}}};
      return {target,body:{status:"committed",view}};
    },
  };
}
const signal = new AbortController().signal;
test("unknown or malformed receipts affect only their answer and survive unrelated writes", async () => {
  const mux = records();
  const decisions = new ActionDecisions("mine",mux);
  const invalid = {4:{phase:"enabled",version:"older"},7:{phase:"created",slot:"custom"},8:{phase:"future"}};
  await mux.call("/append-plugin-records/1/mutation",{target:"mine",input:{
    expected_revision:0, producer:"rsi.action-cards", checkpoint:{session:"mine",decisions:invalid},
  }});
  await decisions.read(signal);
  for (const answer of [4,7,8]) assert.equal(decisions.get(answer),null);
  assert.equal(decisions.get(9),undefined);
  await decisions.save(9,1,{phase:"dismissed"});
  assert.deepEqual(mux.writes.at(-1).checkpoint.decisions,{...invalid,9:{phase:"dismissed"}});
});
test("zero-based optimistic decisions survive reopen, exclude inherited cards and reject stale undo", async () => {
  const mux = records();
  const a = new ActionDecisions("my-session", mux);
  const b = new ActionDecisions("my-session", mux);
  await Promise.all([a.read(signal),b.read(signal)]);
  assert.equal(mux.writes.length,0);
  await a.save(4,0,{phase:"created",slot:"page"});
  await assert.rejects(b.save(4,0,{phase:"dismissed"}), /conflict/);
  assert.equal(b.get(4).slot,"page");
  assert.deepEqual(mux.writes[0].checkpoint,{session:"my-session",decisions:{4:{phase:"created",slot:"page"}}});
  await b.save(4,1,{phase:"created",slot:"sidebar-left"});
  await assert.rejects(a.save(4,1), /conflict/);
  assert.equal(a.get(4).slot,"sidebar-left");
  const child = new ActionDecisions("fork",mux);
  await child.read(signal);
  assert.equal(child.get(4),undefined);
  await a.save(4,2);
  await b.read(signal);
  assert.equal(b.get(4),undefined);
  assert.equal(new Set(mux.writes.map(x=>x.request_id)).size, mux.writes.length);
});

const review = {operation_id:"op-id", source_id:"trusted", name:"rsi.example",
  manifest_sha256:"a".repeat(64),dependency_closure_digests:{"rsi.base":"b".repeat(64)}};

function market(respond) {
  const mux = records();
  const {call} = mux;
  mux.call = (path,req) => path.includes("/package-market/") ? respond(path.split("/package-market/")[1],req) : call(path,req);
  return mux;
}

test("market offers are drawn from an open listing or operator default and never model coordinates", async () => {
  const source = {name:"trusted",url:"https://example.test",public_key:"key"};
  const item = {name:review.name,digest:review.manifest_sha256,selected:null};
  const listing = {id:"listing",source,packages:[item]};
  const calls = [];
  let state = {};
  const mux = market((path,req) => {
    calls.push([path,req]);
    return path === "status/2/read" ? state : {listing};
  });
  assert.equal(await packageOffer(mux,review.name,signal),undefined);
  state = {default_source:source};
  assert.deepEqual(await packageOffer(mux,review.name,signal),{listing,item});
  assert.deepEqual(calls.at(-1),["discover/2/mutation",{source}]);
  state = {listing,default_source:source};
  assert.equal(await packageOffer(mux,"other",signal),undefined);
  assert.equal(calls.length,4);
  const named = {...proposal,details:{...proposal.details,name:review.name,url:"https://untrusted.invalid"}};
  const page = card("~~~action-card\n"+JSON.stringify(named)+"\n~~~");
  assert.equal(page.action.name,review.name);
  assert.equal(page.action.url,undefined);
});

test("an earlier decision cancels a stale review before installation", async () => {
  const requests = [];
  const mux = market((path,req)=>{requests.push([path,req]);return Promise.resolve();});
  const a = new ActionDecisions("mine",mux);
  const b = new ActionDecisions("mine",mux);
  await a.save(4,0,{phase:"dismissed"});
  await assert.rejects(b.applyPlugin(4,0,review,signal), /conflict/);
  assert.deepEqual(requests,[["cancel/1/mutation",{operation_id:"op-id"}]]);
});

test("the exact signed review installs a page, and a rejected undo preserves its receipt", async () => {
  const calls = [];
  const mux = market((path,req)=>{
    calls.push([path,req]);
    if (path === "remove/2/mutation") throw new MuxCallError("domain","stale");
  });
  const actions = new ActionDecisions("mine",mux);
  await actions.applyPlugin(4,0,review,signal,"page");
  const receipt = actions.get(4);
  const pkg = {name:review.name,digest:review.manifest_sha256};
  assert.deepEqual(receipt,{phase:"installed",...pkg,slot:"page"});
  assert.deepEqual(calls,[["install/2/mutation",review]]);
  await assert.rejects(actions.applyPlugin(4,2,pkg,signal,"page"),/rejected/);
  assert.deepEqual(actions.get(4),receipt);
  assert.deepEqual(calls.at(-1),["remove/2/mutation",pkg]);
});

test("a lost install reply checks the same operation after reopening and never repeats it", async () => {
  const calls = [];
  let connected = false;
  const mux = market((path,req)=>{
    calls.push([path,req]);
    if (path === "install/2/mutation") throw new MuxCallError("outcome_unknown","lost");
    if (!connected) throw new Error("offline");
    return {phase:req.wait_while ? "installed" : "installing"};
  });
  const first = new ActionDecisions("mine",mux);
  await assert.rejects(first.applyPlugin(4,0,review,signal),/uncertain/);
  connected = true;
  const second = new ActionDecisions("mine",mux);
  await second.read(signal);
  assert.equal(second.get(4).phase,"changing");
  await second.reconcile(4,second.get(4),signal);
  assert.equal(second.get(4).phase,"installed");
  assert.deepEqual(calls.map(([path])=>path),["install/2/mutation",...Array(3).fill("operation-status/1/read")]);
  assert.deepEqual(calls.at(-1)[1],{operation_id:"op-id",wait_while:"installing"});
});

test("reconciliation without a live operation reads the selection past its first page", async () => {
  const mux = market((path,req)=>{
    assert.equal(path,"status/2/read");
    if (req.after === "abc") return {installed:[{name:review.name,digest:"new"}],more:false};
    return {installed:[{name:"abc",digest:"old"}],more:true};
  });
  assert.equal(await selectedDigest(mux,review.name,signal),"new");
  assert.equal(await selectedDigest(mux,"absent",signal),null);
});

test("Desktop status reuses a supplied first selection page", async () => {
  const status = {installed:[{name:"abc",digest:"old"}],more:true};
  const calls = [];
  const mux = market((path,req)=>{
    calls.push([path,req]);
    return {installed:[{name:"desktop",digest:"current"}],more:false};
  });
  assert.equal(await selectedDigest(mux,"abc",signal,status),"old");
  assert.equal(await selectedDigest(mux,"desktop",signal,status),"current");
  assert.deepEqual(calls,[["status/2/read",{after:"abc"}]]);
});

test("a foreign receipt cannot change the selected answer checkpoint", async () => {
  const mux = records();
  const actions = new ActionDecisions("mine", {
    async call(...args) { return {...await mux.call(...args),target:"other"}; },
  });
  await assert.rejects(actions.read(signal), /card.readFailed/);
  await assert.rejects(actions.save(4,0,{phase:"dismissed"}), /card.readFailed/);
  assert.equal(actions.revision,0);
  assert.equal(actions.get(4),undefined);
});
