import test from "node:test";
import assert from "node:assert/strict";
import {jsonFields} from "../src/primitives/json-tree.ts";
import {matchesTrajectory, trajectoryRows} from "../src/features/conversation/trajectory-view.ts";

test("a turn can span many settlements, with no elapsed times across a missing or reversed clock", () => {
  const entries = [100,120,118,undefined,150,200].map((timestampMs, i)=>({
    id:String(i),turnId:i<5?"turn":"later",role:i===0?"user":"tool",text:"",timestampMs,
  }));
  let lookups = 0;
  const rows = trajectoryRows(entries,id=>{
    lookups++;
    return id==="turn" ? {admitted_ms:95,end:{status:"completed",at_ms:160}} : {end:{status:"failed"}};
  });
  assert.equal(lookups,2);
  assert.deepEqual(entries.map(entry=>rows.get(entry).elapsed),[undefined,20,undefined,undefined,undefined,50]);
  assert.equal(rows.get(entries[0]).turn.first,entries[0]);
  assert.equal(rows.get(entries[4]).turn.duration,65);
  assert.equal(rows.get(entries[5]).turn.duration,undefined);
  assert.equal(rows.get(entries[5]).turn.number,2);
});

test("search includes source labels without visiting structured tool results", () => {
  const entry = {role:"system",text:"",notice:{kind:"context",source:"skill_catalog"}};
  assert(matchesTrajectory(entry,/available skills/i));
  assert(!matchesTrajectory({role:"tool",text:"",toolResult:{get value(){throw Error("untouched");}}},/nothing/));
});

test("the JSON field iterator leaves offscreen siblings and child values untouched", () => {
  const first = {get nested(){throw Error("unopened branch");}};
  const data = {first, get hidden(){throw Error("another page");}};
  assert.equal(jsonFields(data).next().value[1],first);
  assert.deepEqual([...jsonFields([false,0,null])],[["0",false],["1",0],["2",null]]);
});
