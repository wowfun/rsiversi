import assert from "node:assert/strict";
import test from "node:test";
import {
  appendEntry, flatEntries, prependEntries, sharedEntryCount, transcript,
} from "../src/models/conversation-entries.ts";
import { assembleConversationTurns } from "../src/features/conversation/process-folding.ts";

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
