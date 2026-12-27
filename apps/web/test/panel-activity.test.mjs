import assert from "node:assert/strict";
import test from "node:test";
import { foldPanelGroups } from "../src/features/conversation/panel-activity.ts";

function collapsed(...counts) {
  const folded = [];
  foldPanelGroups(counts.map(([total, active], index) => ({
    total, active,
    fold(value) { if (value) folded.push(index); },
  })));
  return folded;
}

test("the Session panel collapses the least disruptive groups first across all ten rows", () => {
  assert.deepEqual(collapsed([10, 7]), []);
  assert.deepEqual(collapsed([7, 7], [4, 2]), [1]);
  assert.deepEqual(collapsed([6, 4], [6, 6]), [1]);
  assert.deepEqual(collapsed([6, 3], [6, 4], [5, 1]), [1, 0, 2]);
});

test("a one-row saving cannot justify an extra disclosure", () => {
  assert.deepEqual(collapsed([5, 5], [4, 3], [2, 1]), []);
  assert.deepEqual(collapsed([5, 5], [4, 4], [2, 0]), [2]);
});
