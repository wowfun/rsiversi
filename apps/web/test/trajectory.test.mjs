import test from "node:test";
import assert from "node:assert/strict";
import {jsonFields} from "../src/primitives/json-tree.ts";
import {changedLines, mergeRequests, throughput} from "../src/features/conversation/trajectory-request.ts";
import {noticeLabel} from "../src/features/conversation/recorded-notice.ts";
import {matchesTrajectory, trajectoryRows, trajectoryPreview} from "../src/features/conversation/trajectory-view.ts";

test("a turn can span many settlements, with no elapsed times across a missing or reversed clock", () => {
  const entries = [100,120,118,undefined,150,200].map((timestampMs, i)=>({
    id:String(i),turnId:i<5?"turn":"later",role:i===0?"user":"tool",text:"",timestampMs,
  }));
  let lookups = 0;
  const failure = {end:{status:"failed",code:"workspace.admission"},started:0,settled:0};
  const {rows,canFoldTurns,hasCalls,hasSubcalls} = trajectoryRows(entries,id=>{
    lookups++;
    return id==="turn" ? {admitted_ms:95,end:{status:"completed",at_ms:160}} : failure;
  });
  assert.equal(lookups,2);
  assert.equal(canFoldTurns,true);
  assert.equal(hasCalls,true);
  assert.equal(hasSubcalls,false);
  assert.deepEqual(entries.map(entry=>rows.get(entry).elapsed),[undefined,20,undefined,undefined,undefined,50]);
  assert.equal(rows.get(entries[0]).turn.first,entries[0]);
  assert.equal(rows.get(entries[4]).turn.duration,65);
  assert(rows.get(entries[0]).turn.multiple);
  assert(!rows.get(entries[5]).turn.multiple);
  assert.equal(rows.get(entries[4]).turn.issue,undefined);
  assert.equal(rows.get(entries[5]).turn.issue,failure);
  assert.equal(rows.get(entries[5]).turn.duration,undefined);
  assert.equal(rows.get(entries[5]).turn.number,2);
});

test("search includes source labels without visiting structured tool results", () => {
  for (const [source, label] of [
    ["skill_catalog", "Available skills"],
    ["plugin_context", "Plugin context"],
    ["runtime_context", "Runtime environment"],
    ["agent", "Message from agent"],
    ["completion", "Subagent finished"],
    ["completion_cancelled", "Subagent stopped"],
    ["completion_failed", "Subagent failed"],
  ]) {
    const entry = {role:"system",text:"",notice:{kind:"context",source}};
    assert.equal(noticeLabel(entry),label);
    assert(matchesTrajectory(entry,new RegExp(label,"i")));
  }
  assert(!matchesTrajectory({role:"tool",text:"",toolResult:{get value(){throw Error("untouched");}}},/nothing/));
});

test("Trajectory uses GFM text and image descriptions without constructing a document", () => {
  assert.equal(trajectoryPreview("**Chat**: [go](https://invalid/) ![a *diagram*](https://private/) &amp; `&lt;`"),
    "Chat: go a diagram & &lt;");
  assert.equal(trajectoryPreview("# 見出し\n\n> one  \ntwo\n\n- [x] **done**\n- <em>literal</em>"),
    "見出し one two done <em>literal</em>");
  assert.equal(trajectoryPreview("A | B\n---|---\n1 | 2\n\n```ts\nconst x = 3;\n```"),
    "A B 1 2 const x = 3;");
});

test("Trajectory bounds input separately from the one-line output and never splits an emoji", () => {
  assert.equal(trajectoryPreview("a".repeat(239)+"🍎z"), "a".repeat(239)+"…");
  assert.equal(trajectoryPreview("[short]("+"a".repeat(1015)+")trailing"), "short…");
  assert.equal(trajectoryPreview("abc"+" ".repeat(500)+"def"), "abc def");
  assert.equal(trajectoryPreview("a".repeat(240)), "a".repeat(240));
});

test("the JSON field iterator leaves offscreen siblings and child values untouched", () => {
  const first = {get nested(){throw Error("unopened branch");}};
  const data = {first, get hidden(){throw Error("another page");}};
  assert.equal(jsonFields(data).next().value[1],first);
  assert.deepEqual([...jsonFields([false,0,null])],[["0",false],["1",0],["2",null]]);
});

test("only recorded request stages enter the ledger, in durable order with their preceding intent", () => {
  const entries = [1,7,11].map(factSeq=>({id:"fact:"+factSeq,factSeq,role:"user",text:"hello"}));
  assert.equal(mergeRequests(entries,[]),entries);
  const first = {seq:3,intent_seq:3,model:"test",effect_id:"initial",timestamp_ms:2};
  const unavailable = {seq:6,effect_id:"missing",timestamp_ms:4,unavailable:"budget"};
  const result = mergeRequests(entries,[first,unavailable,{...first,seq:9,intent_seq:9,effect_id:"next"}]);
  assert.deepEqual(result.map(e=>e.id),["fact:1","request:3","request:6","fact:7","request:9","fact:11"]);
  assert.equal(result[1].request,first);
  assert.equal(result[2].previousIntent,3);
  assert.equal(result[4].previousIntent,undefined);
  assert.equal(result[4].number,3);
  assert(matchesTrajectory(result[1],/test/));
  assert(matchesTrajectory(result[4],/Request #3/));
});

test("throughput uses measured generation time alone, including a zero first-output delay", () => {
  const row = {elapsed_ms:500,tokens:{output_tokens:5}};
  assert.equal(throughput(row),undefined);
  assert.equal(throughput({...row,first_output_ms:0}),10);
  assert.equal(throughput({...row,first_output_ms:250}),20);
  assert.equal(throughput({...row,first_output_ms:500}),undefined);
  assert.equal(throughput({...row,first_output_ms:501}),undefined);
});

test("system prompt comparison preserves additions, deletions and blank lines", () => {
  assert.deepEqual(changedLines("head\nold\ntail","head\nnew\ntail"),{removed:"old",added:"new"});
  assert.deepEqual(changedLines("only\n","only"),{removed:"",added:undefined});
  assert.deepEqual(changedLines("","a\nb"),{removed:undefined,added:"a\nb"});
  assert.deepEqual(changedLines("text","text"),{removed:undefined,added:undefined});
});
