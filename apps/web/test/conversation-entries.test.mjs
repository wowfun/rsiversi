import assert from "node:assert/strict";
import test from "node:test";
import {
  appendEntry, flatEntries, prependEntries, sharedEntryCount, transcript,
} from "../src/models/conversation-entries.ts";
import { assembleConversationTurns, focusedStep, projectFoldedChatItems } from "../src/features/conversation/process-folding.ts";

function row(seq) {
  return {id:String(seq), factSeq:seq, role:seq % 2 ? "assistant" : "user",
    text:"text "+seq, turnId:String(Math.floor(seq / 2))};
}

test("paged history keeps prior snapshots stable through append, edits and partially filled prepends", () => {
  const flat = Array.from({length:310}, (_, i) => row(600+i));
  let loaded = transcript(flat);
  const before = loaded;
  const snapshot = flatEntries(before);
  assert.equal(flatEntries(before), snapshot);
  for (let n = 0; n < 400; n++) {
    const entry = row(910+n);
    const previous = loaded;
    loaded = appendEntry(loaded, entry);
    assert.equal(sharedEntryCount(previous, loaded), previous.length);
    assert.equal(previous.at(-1), flat.at(-1));
    flat.push(entry);
  }
  for (const size of [128, 1, 255, 216]) {
    const older = Array.from({length:size}, (_, i) => row(flat[0].factSeq-size+i));
    const previous = loaded;
    loaded = prependEntries(older, previous);
    flat.unshift(...older);
    assert.equal(sharedEntryCount(previous, loaded), 0);
    assert.equal(loaded.at(-loaded.length), flat[0]);
    assert.equal(loaded.at(-loaded.length - 1), undefined);
    assert.equal(loaded.at(loaded.length), undefined);
    for (const [i, entry] of flat.entries()) assert.equal(loaded.at(i), entry);
  }
  for (const index of [0, 17, 127, 128, 256, 899, flat.length - 1]) {
    const previous = loaded;
    flat[index] = {...flat[index], rating:"up"};
    loaded = loaded.with(index, flat[index]);
    assert.equal(sharedEntryCount(previous, loaded), index);
    assert.equal(loaded.findLastIndex(entry => entry.id === String(index)), index);
    assert.equal(loaded.find(entry => entry.id === String(index)), flat[index]);
  }
  assert.deepEqual(flatEntries(loaded), flat);
  assert.deepEqual([...loaded], flat);
  assert.deepEqual(snapshot, flat.slice(600, 910).map(({rating, ...original}) => original));
  assert.deepEqual([...before],snapshot);
});

test("a tail edit rebuilds its turn and reuses every completed turn preceding it", () => {
  let entries = [];
  for (let i = 0; i < 257; i++) entries = appendEntry(entries, row(i));
  const first = assembleConversationTurns(entries);
  const settled = appendEntry(entries, row(257));
  const turns = assembleConversationTurns(settled, entries);
  assert.equal(turns[127], first[127]);
  assert.notEqual(turns[128], first[128]);
  assert.equal(turns[128].body[0], settled.at(-1));
  const changed = settled.with(255, {...settled.at(255), rating:"down"});
  const amended = assembleConversationTurns(changed, settled);
  assert.equal(amended[126], turns[126]);
  assert.notEqual(amended[127], turns[127]);
  assert.equal(amended[127].body[0].rating, "down");
  assert.deepEqual(amended, assembleConversationTurns([...changed]));
});

test("a settled trigger without a reply keeps the outcome on the trigger", () => {
  const policy = {viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"};
  const entries = [{id:"scheduled",factSeq:1,role:"system",turnId:"t",text:"",
    notice:{kind:"context",source:"schedule"}}];
  const turns = assembleConversationTurns(entries);
  const rows = running => projectFoldedChatItems(turns,policy,new Map(),{lastTurnRunning:running});
  assert.equal(rows(true)[0].outcome,undefined);
  assert.equal(rows(false)[0].outcome,true);
  const replied = assembleConversationTurns([...entries,{id:"reply",factSeq:2,role:"assistant",turnId:"t",text:"Done"}],entries);
  const [trigger,reply] = projectFoldedChatItems(replied,policy,new Map());
  assert.equal(trigger.outcome,undefined);
  assert.equal(reply.outcome,"before");
  const delayed = assembleConversationTurns([...entries,{id:"context",factSeq:2,role:"system",turnId:"t",text:"",
    notice:{kind:"system_prompt"}}]);
  const [prompt,step] = projectFoldedChatItems(delayed,{...policy,collapseTiming:"next-input"},new Map());
  assert.equal(step.kind,"step-fold");
  assert.equal(prompt.outcome,true);
});

test("successive subagent completion turns keep their own marks across append and backward paging", () => {
  const base = [
    {id:"u1", factSeq:1, role:"user", text:"spawn two subagents", turnId:"t1"},
    {id:"a1", factSeq:2, role:"assistant", text:"delegated", turnId:"t1"},
    {id:"s2-prompt", factSeq:3, role:"system", text:"", turnId:"t2", notice:{kind:"system_prompt"}},
    {id:"s2-trig", factSeq:4, role:"system", text:"child 1 done", turnId:"t2", notice:{kind:"context", source:"completion"}},
    {id:"a2", factSeq:5, role:"assistant", text:"reviewed child 1", turnId:"t2"},
  ];
  const initial = transcript(base);
  const firstPass = assembleConversationTurns(initial);
  assert.equal(firstPass.length, 2);
  assert.equal(firstPass[1].triggerEntry?.id, "s2-trig");

  let extended = appendEntry(initial, {
    id:"s3-trig", factSeq:6, role:"system", text:"child 2 done", turnId:"t3", notice:{kind:"context", source:"completion"},
  });
  extended = appendEntry(extended, {
    id:"a3", factSeq:7, role:"assistant", text:"reviewed child 2", turnId:"t3",
  });

  const incremental = assembleConversationTurns(extended, initial);
  const full = assembleConversationTurns([...extended]);
  assert.equal(incremental.length, 3);
  assert.equal(incremental[0], firstPass[0]);
  assert.equal(incremental[1].triggerEntry?.id, "s2-trig");
  assert.equal(incremental[1].finalAssistantEntry?.id, "a2");
  assert.equal(incremental[2].finalAssistantEntry?.id, "a3");
  assert.equal(incremental[2].triggerEntry?.id, "s3-trig");
  assert.deepEqual(incremental.map(turn => turn.ordinal), [1,2,3]);
  assert.deepEqual(incremental.map(turn => turn.stepCount), [0,1,0]);
  const policy = {viewMode:"standard",collapseTiming:"completion",foldedReplies:"all"};
  const projected = projectFoldedChatItems(incremental, policy, new Map());
  assert.deepEqual(projected.map(i => i.key), [
    "u1","a1","trigger:s2-trig","a2","trigger:s3-trig","a3",
  ]);
  assert.equal(projected[2].key, incremental[1].anchorEntryId);
  assert.equal(projected[2].work.turnKey, "turn:t2");
  assert.equal(projected[2].outcome, undefined);
  assert.equal(projected[2].work.stepCount, 1);
  assert.equal(projected[4].work, undefined);
  const expanded = projectFoldedChatItems(incremental, policy, new Map([["turn:t2",true]]));
  assert.equal(expanded[2].work.expanded,true);
  assert.equal(expanded[3].key,"step:s2-prompt");
  assert.equal(focusedStep(incremental[2], incremental[2].finalAssistantEntry), "step:a3");
  assert.deepEqual(incremental, full);
  const items = [...extended];
  for (const split of [3,4,5,6]) {
    const tail = transcript(items.slice(split));
    assembleConversationTurns(tail);
    assert.deepEqual(assembleConversationTurns(prependEntries(items.slice(0,split),tail),tail), full);
  }
});
