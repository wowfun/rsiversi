import assert from 'node:assert/strict';
import test from 'node:test';
import { fixtureReply } from '../web-product/service.mjs';
import { verifyStoredTurns } from './conversation-open.mjs';

const prompts = ['first', 'last'];
const [first, reply, last, answer] = prompts.flatMap(text => [
  { role: 'user', text }, { role: 'assistant', text: fixtureReply(text) },
]);

test('committed history can split a pair across pages and include metadata-only pages', async () => {
  const pages = [
    { entries: [answer], next: 12 },
    { entries: [], next: 11 },
    { entries: [first, reply, last] },
  ];
  const reads = [];
  const result = await verifyStoredTurns(prompts, async (before, cursor) => {
    reads.push([before, cursor]);
    return { cursor: 15, ...pages.shift() };
  });
  assert.deepEqual(reads, [[undefined, undefined], [12, 15], [11, 15]]);
  assert.deepEqual(result, { verified_turns: 2, durable_seq: 15 });
});

test('wrong, duplicated or missing committed messages and invalid cursors fail verification', async () => {
  for (const entries of [[last, answer], [last, answer, first, reply], [first, reply, last, reply],
    [first, reply, last, { ...answer, role: 'user' }], [first, first, reply, last, answer]]) {
    await assert.rejects(verifyStoredTurns(prompts, async () => ({ cursor: 15, entries })), /conversation/);
  }
  for (const second of [{ cursor: 15, next: 12 }, { cursor: 16 }]) {
    const pages = [{ cursor: 15, entries: [last, answer], next: 12 }, { entries: [first, reply], ...second }];
    await assert.rejects(verifyStoredTurns(prompts, async () => pages.shift()), /cursor/);
  }
});
