import test from "node:test";
import assert from "node:assert/strict";
import { clientPreferences } from "../src/models/client-preferences.ts";
import { WorkbenchController } from "../src/models/session-store.ts";
import { cacheHitPercent, outputSpeed, readTokenCounts, TurnUsageWindow } from "../src/models/usage.ts";
import { decodeSettledAttempt } from "../src/models/model-live.ts";

const first = {input_tokens:100, output_tokens:18, cache_read_tokens:90, cache_write_tokens:6, reasoning_tokens:12};
const second = {input_tokens:20, output_tokens:2, cache_read_tokens:0};
const part = {admitted_ms:0, end:{status:"completed",at_ms:1234}, started:1, settled:1, tokens:first};
const attempt = {v:2, records:[
  {k:"reasoning", i:0, t0:0, s:["Checking"]},
  {k:"text", i:1, t0:12, s:["Done"]},
  {k:"event", t:15, e:{type:"usage",usage:second}},
  {k:"event", t:16, e:{type:"finished",reason:"stop"}},
]};

test("settled usage includes hidden attempts and rejects unsafe or contradictory counts", () => {
  assert.deepEqual(decodeSettledAttempt(attempt), {text:"Done",reasoning:"Checking",usage:second});
  assert.deepEqual(decodeSettledAttempt(attempt, false), {text:"",reasoning:"",usage:second});
  const failed = {v:2, records:[attempt.records[1],{k:"event", t:16, e:{type:"failed"}}]};
  assert.equal(decodeSettledAttempt(failed).failed, true);
  for (const data of [null, {}, {...first,input_tokens:1.5}, {...first,output_tokens:-1},
    {...first,reasoning_tokens:19}, {...first,cache_write_tokens:11}, {...first,cache_read_tokens:"2"},
    {...first,input_tokens:Number.MAX_SAFE_INTEGER}]) assert.equal(readTokenCounts(data), undefined);
  assert.equal(cacheHitPercent(first), "90");
  assert.equal(cacheHitPercent(second), "0");
  assert.equal(cacheHitPercent({input_tokens:0,output_tokens:18,cache_read_tokens:0}), undefined);
  assert.equal(outputSpeed({decode_ms:250,decode_output_tokens:20}),80);
  assert.equal(outputSpeed({decode_ms:0,decode_output_tokens:20}),undefined);
});

test("rounded percentages distinguish every partial hit from a full cache hit", () => {
  const hit = (read, total, places) => cacheHitPercent({input_tokens:total, output_tokens:0, cache_read_tokens:read}, places);
  assert.equal(hit(null, 5), undefined);
  assert.equal(hit(5, 5), "100");
  assert.equal(hit(29, 200), "15");
  assert.equal(hit(29, 200, 1), "14.5");
  assert.equal(hit(4, 5, 1), "80");
  assert.equal(hit(199, 200), "99.5");
  assert.equal(hit(9999, 10000, 1), "99.99");
  const max = Number.MAX_SAFE_INTEGER;
  assert.equal(hit(max - 1, max), "99.99999999999999");
  assert.equal(hit(Math.floor(max / 2), max), "50");
  assert.equal(hit(1, max, 1), "0");
});

test("a partial, unreported or overflowing attempt suppresses the entire Turn reading", () => {
  const history = new TurnUsageWindow();
  history.include({
    cancelled:{...part,end:{status:"cancelled"}},
    active:{...part, end:undefined}, prefix:{...part, admitted_ms:undefined},
    abandoned:{...part,started:2}, empty:{...part,tokens:null}, unsafe:{...part,tokens:{...first,input_tokens:NaN}},
    partial:{...part,tokens:undefined}, overflow:{...part,tokens:{input_tokens:Number.MAX_SAFE_INTEGER,output_tokens:0}},
    zero:{...part,tokens:{input_tokens:0,output_tokens:0}},
  });
  history.include({partial:part,overflow:part});
  assert.deepEqual(history.complete("cancelled"), first);
  assert.equal(history.answered("cancelled"), false);
  assert.equal(history.answered("active"), false);
  assert.equal(history.answered("prefix"), false);
  assert.equal(history.answered("empty"), true);
  for (const id of ["active","prefix","abandoned","empty","unsafe","partial","overflow"]) {
    assert.equal(history.complete(id), undefined, id);
  }
  assert.deepEqual(history.complete("zero"), {input_tokens:0,output_tokens:0});
});

test("history, an older page and live settlement share a cursor and release readings on switch", async t => {
  let observe;
  const reads = [];
  const controller = new WorkbenchController({
    connected:true, close() {}, onStatusChange:() => () => {},
    subscribe(path, _, handlers) {
      if (path.includes("/session/surface-observe/")) observe = handlers.onItem;
      return () => {};
    },
    async call(path, req) {
      if (!path.includes("/session/conversation-history/")) return {body:[]};
      assert.match(path, /conversation-history\/16\/read$/);
      reads.push(req.input.before);
      const head = req.target === "first" && req.input.before === null;
      return {target:req.target,body:{
        is_root:req.target==="first", durable_control_seq:0, durable_seq:15, entries:[], next_before_seq:head ? 8 : null,
        running:head, turn_usage:req.target !== "first" ? undefined : head ? {
          older:{...part,admitted_ms:undefined,started:0},
          current:{...part,end:undefined,started:2},
        } : {older:{admitted_ms:0,end:undefined,started:1,settled:0}},
      }};
    },
  });
  t.after(() => controller.dispose());
  await controller.selectSession("first");
  assert.equal(controller.turnUsage("older"), undefined);
  assert.equal(controller.canOfferAction("older"),false);
  await controller.loadEarlierHistory();
  assert.equal(controller.canOfferAction("older"),true);
  assert.deepEqual(controller.turnUsage("older"), first);
  function publish(seq, body) {
    observe({source:"history",target:"first",body:{kind:"fact",durable_fact_seq:seq,fact:{seq,timestamp_ms:2890,body:{turn_id:"current",...body}}}});
  }
  const settlement = {type:"model_attempt_settled",effect_id:"hidden",purpose:"context_compaction",attempt};
  publish(16,settlement);
  publish(16,settlement);
  assert.equal(controller.turnUsage("current"), undefined);
  assert.equal(controller.canOfferAction("current"),false);
  publish(17,{type:"turn_terminal",outcome:{status:"completed"}});
  assert.equal(controller.canOfferAction("current"),true);
  assert.equal(controller.turnResult("current").admitted_ms,0);
  assert.deepEqual(controller.turnResult("current").end,{status:"completed",at_ms:2890});
  const usage = controller.turnUsage("current");
  assert.equal(usage.input_tokens, 120);
  assert.equal(usage.output_tokens, 20);
  assert.equal(usage.cache_read_tokens, 90);
  assert.equal(usage.cache_write_tokens, undefined);
  assert.equal(usage.reasoning_tokens, undefined);
  assert.deepEqual(controller.store.getSnapshot().entries, []);
  assert.deepEqual(reads, [null,8]);
  publish(18,{type:"turn_terminal",turn_id:"error",outcome:{
    status:"partial_failed", code:"provider.authentication", message:"Diagnostic withheld", media:[{}],
  }});
  assert.deepEqual(controller.turnResult("error").end, {status:"partial_failed",code:"provider.authentication"});
  assert.equal(controller.canOfferAction("error"),false);
  publish(19,{type:"turn_terminal",turn_id:"network",outcome:{
    status:"failed", code:"provider.timeout", message:"Response interrupted after 45 seconds",
  }});
  assert.equal(controller.turnResult("network").end.diagnostic,"Response interrupted after 45 seconds");
  await controller.selectSession("other");
  assert.equal(controller.canOfferAction("current"),false);
  assert.equal(controller.turnUsage("current"), undefined);
  assert.equal(controller.turnUsage("older"), undefined);
});

test("partial Session metrics never turn reported subsets into exact totals", async t => {
  let complete = false;
  const summary = {attempts:2, reported_attempts:1, tokens:first};
  let calls = 0;
  const controller = new WorkbenchController({
    connected:true, close() {}, onStatusChange:() => () => {},
    async call(path) {
      calls++;
      assert.match(path,/metrics\/2\/read$/);
      return {target:"selected",body:{complete,summary}};
    },
  });
  t.after(() => controller.dispose());
  const read = () => controller.readSessionMetrics("selected");
  assert.deepEqual(await read(), {sessionId:"selected",incomplete:true});
  complete = true;
  const partial = await read();
  assert.equal(partial.tokens, undefined);
  assert.equal(partial.attempts, 2);
  summary.reported_attempts = 2;
  assert.deepEqual((await read()).tokens, first);
  assert.equal(calls,3);
});

test("a visible metrics scan stops when the shared cursor stops advancing or the request is retired", async t => {
  const cancel = new AbortController();
  const pages = [128, 256, 256, 384, 512];
  const controller = new WorkbenchController({
    connected:true, close() {}, onStatusChange:() => () => {},
    async call() {
      const through_seq = pages.shift();
      if (through_seq === 384) cancel.abort();
      return {target:"selected",body:{complete:false, watermark:512, summary:{through_seq}}};
    },
  });
  t.after(() => controller.dispose());
  const read = () => controller.readSessionMetrics("selected", cancel.signal, () => true);
  assert.deepEqual(await read(), {sessionId:"selected",incomplete:true});
  assert.deepEqual(pages, [384, 512]);
  assert.deepEqual(await read(), {sessionId:"selected",incomplete:true});
  assert(cancel.signal.aborted);
  assert.deepEqual(pages, [512]);
});

test("display edits preview immediately and share revision and observation with the profile", async () => {
  let observer;
  const writes = [];
  const boot = {scope_id:"a",revision:4,value:{web:{submit_key:"enter",busy_submit:"queue"},
    display:{folded_replies:"final"}}};
  let display = boot.value.display;
  const prefs = clientPreferences({
    subscribe(_path,_args,handlers) {observer = handlers; return () => {};},
    async call(_path,request) {
      writes.push(request);
      display = {...display,...request.fields};
      return {...boot,revision:request.expected.revision + 1,value:{...boot.value,display}};
    },
  },assert.fail,boot);
  prefs.connect();
  const read = prefs.displayStore.getSnapshot;
  assert.deepEqual(read(), {transcript_view:"detailed",collapse_timing:"completion",folded_replies:"final",performance_usage:"detailed"});
  const events = [];
  prefs.displayStore.subscribe(() => events.push(read()));
  const first = prefs.setDisplay("collapse_timing","next-input");
  const second = prefs.setDisplay("performance_usage","compact");
  assert.equal(read().performance_usage,"compact");
  assert.equal(read().collapse_timing,"next-input");
  assert.equal(writes.length,0);
  await Promise.all([first, second, prefs.setDisplay("performance_usage","compact")]);
  assert.deepEqual(writes.map(w => [w.expected.revision,w.parent,w.fields]), [
    [4,"display",{collapse_timing:"next-input"}], [5,"display",{performance_usage:"compact"}],
  ]);
  assert.equal(events.length,2,"receipts do not re-render folded turns");
  observer.onItem({...boot,revision:7,value:{...boot.value,display:{...display,transcript_view:"standard"}}});
  assert.equal(read().transcript_view,"standard");
  observer.onItem({...boot,revision:8,value:{...boot.value,display:{...display,transcript_view:"standard"},locale:"zh-CN"}});
  assert.equal(events.length,3);
});

test("display changes roll back failures and drop old registration edits without touching device storage", async () => {
  let observer;
  const errors = [], writes = [];
  const boot = {scope_id:"a",revision:1,value:{web:{submit_key:"enter",busy_submit:"queue"}}};
  const prefs = clientPreferences({
    subscribe(_path,_args,handlers) {observer = handlers; return () => {};},
    call() {const write = Promise.withResolvers(); writes.push(write); return write.promise;},
  },message => errors.push(message),boot);
  prefs.connect();
  const read = prefs.displayStore.getSnapshot;
  const save = prefs.setDisplay("transcript_view","compact");
  await Promise.resolve();
  assert.equal(read().transcript_view,"compact");
  writes[0].reject(new Error("conflict"));
  await save;
  assert.equal(read().transcript_view,"detailed");
  assert.deepEqual(errors,["conflict"]);
  const late = prefs.setDisplay("transcript_view","verbose");
  await Promise.resolve();
  const superseded = prefs.setDisplay("folded_replies","final");
  observer.onItem({...boot,scope_id:"b",revision:0,value:{...boot.value,display:{transcript_view:"standard"}}});
  writes[1].resolve({...boot,revision:2,value:{...boot.value,display:{transcript_view:"verbose"}}});
  await Promise.all([late,superseded]);
  assert.equal(read().transcript_view,"standard");
  assert.equal(read().folded_replies,"all");
  assert.equal(writes.length,2);
  observer.onItem({...boot,scope_id:"b",revision:1,value:{...boot.value,display:{transcript_view:"old"}}});
  assert.equal(errors.length,2);
  assert.equal(read().transcript_view,"standard");
  prefs.disconnect();
  await prefs.setDisplay("transcript_view","compact");
  assert.equal(writes.length,2);
});

test("a usage window invalidates folded rows only on observation changes", () => {
  const turns = new TurnUsageWindow();
  turns.clear();
  turns.include({});
  assert.equal(turns.version,0);
  let seen = turns.version;
  for (const apply of [() => turns.admit("t",1), () => turns.start("t"), () => turns.settle("t",first),
    () => turns.finish("t",{status:"completed"}), () => turns.include({other:part}), () => turns.clear()]) {
    apply();
    assert(turns.version > seen);
    seen = turns.version;
    turns.complete("t");
    turns.answered("t");
    turns.result("t");
    assert.equal(turns.version,seen);
  }
});
