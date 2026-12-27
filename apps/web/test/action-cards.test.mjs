import test from "node:test";
import assert from "node:assert/strict";
import { proposedAction } from "../src/features/conversation/action-cards.ts";
import { assembleConversationTurns, projectFoldedChatItems } from "../src/features/conversation/process-folding.ts";
import { ActionDecisions, reviewPlugin } from "../src/models/action-decisions.ts";
import { MuxCallError } from "../src/kernel/mux-client.ts";

const proposal = {action:"create_personalized_page", title:" My notes ", brief:" Recent work ",
  details:{slot:"sidebar-right", initialContent:"## Today"}};
const json = JSON.stringify(proposal);
const tick = "\x60\x60\x60";
const offer = "~~~action-card\n" + json + "\n~~~";
const entry = (text, extra = {}) => ({id:"assistant-1",turnId:"t",factSeq:4,role:"assistant",text,...extra});
const card = text => proposedAction(entry(text));
const policy = {viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"};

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

const target = {root:"1".repeat(64),profile:"current",leaf:"feature"};
const plugin = "rsi.feature";
function profile() {
  const leaf = {target,plugin,enabled:false,allowed:["enable","disable"]};
  const commits = [];
  const api = {
    leaf,commits,version:"0".repeat(64), extra:[],
    async readProfilePage(id,after) {
      return {root:target.root,selected:"current",profiles:[],leaves:id ? (after ? [leaf] : api.extra) : [],next:id && !after ? "earlier" : null};
    },
    async previewProfileLeaf(selected,enabled) {
      return {host_epoch:"generation",target:selected,enabled,plugin,effective_enabled:enabled,
        previous_enabled:leaf.enabled,previous_version:api.version,digest:"review-"+api.version};
    },
    async commitProfileLeaf(preview) {
      commits.push(preview);
      if (preview.previous_version !== api.version) throw new MuxCallError("domain","conflict");
      leaf.enabled = preview.enabled;
      api.version = String(commits.length).repeat(64);
      return {state:"saved",version:api.version,application:"restart_required",directory_synced:true};
    },
  };
  return api;
}
test("a review resolves one exact permitted target, stores the publication, and an inverse must match its version", async () => {
  const setup = profile();
  const mux = records();
  const actions = new ActionDecisions("mine",mux);
  await actions.read(signal);
  const approval = await reviewPlugin(setup, plugin, signal);
  assert.deepEqual(setup.commits,[]);
  await actions.applyPlugin(4,0,approval,setup);
  const enabled = actions.get(4);
  assert.equal(enabled.version,setup.version);
  assert.equal(enabled.application,"restart_required");
  assert.equal(setup.leaf.enabled, true);
  setup.version = "c".repeat(64);
  await assert.rejects(reviewPlugin(setup,plugin,signal,enabled), /changed/);
  assert.equal(setup.commits.length,1);
  setup.version = enabled.version;
  const inverse = await reviewPlugin(setup,plugin,signal,enabled);
  setup.version = "d".repeat(64);
  await assert.rejects(actions.applyPlugin(4,actions.revision,inverse,setup), /rejected/);
  assert.equal(setup.leaf.enabled,true);
  assert.deepEqual(actions.get(4),enabled);
  setup.version = enabled.version;
  await actions.applyPlugin(4,actions.revision,await reviewPlugin(setup, plugin,signal,enabled),setup);
  assert.equal(setup.leaf.enabled,false);
  assert.equal(actions.get(4).phase,"disabled");
});
test("an ambiguous, enabled, missing or unauthorized plugin cannot be changed", async () => {
  const setup = profile();
  await assert.rejects(reviewPlugin(setup,"different",signal), /noPlugin/);
  setup.extra = [{...setup.leaf,target:{...target, leaf:"another"}}];
  await assert.rejects(reviewPlugin(setup,plugin,signal), /ambiguous/);
  setup.extra = [];
  setup.leaf.enabled = true;
  await assert.rejects(reviewPlugin(setup,plugin,signal), /alreadyEnabled/);
  setup.leaf.enabled = false;
  setup.leaf.allowed = ["disable"];
  await assert.rejects(reviewPlugin(setup,plugin,signal), /permission/);
  assert.deepEqual(setup.commits,[]);
});
test("an earlier decision wins before a grant is used, a lost reply stays uncertain after restart", async () => {
  const mux = records();
  const setup = profile();
  const a = new ActionDecisions("mine",mux);
  const b = new ActionDecisions("mine",mux);
  await Promise.all([a.read(signal),b.read(signal)]);
  const review = await reviewPlugin(setup,plugin,signal);
  await a.save(4,0,{phase:"dismissed"});
  await assert.rejects(b.applyPlugin(4,0,review,setup), /conflict/);
  assert.deepEqual(setup.commits,[]);
  await a.save(4,1);
  let sent = 0;
  setup.commitProfileLeaf = async () => { sent++; throw new MuxCallError("outcome_unknown","lost"); };
  await assert.rejects(a.applyPlugin(4,2,review,setup), /uncertain/);
  await b.read(signal);
  assert.equal(b.get(4).phase,"changing");
  assert.equal(sent,1);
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
