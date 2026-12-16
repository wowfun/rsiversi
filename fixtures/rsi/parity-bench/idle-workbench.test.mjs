import assert from 'node:assert/strict';
import test from 'node:test';
import { sendReferenceSeed, openIdleWorkbench } from './idle-workbench.mjs';

test('reference preparation restores a discarded draft and submits only once', async () => {
  const fills = [];
  let draft;
  const editor = {
    fill: async value => { fills.push(value); draft = fills.length === 1 ? '' : value; },
    innerText: async () => draft,
  };
  let clicks = 0;
  const send = {
    isEnabled: async () => Boolean(draft),
    click: async () => { ++clicks; draft = ''; },
  };
  await sendReferenceSeed(editor, send, 'first turn');
  assert.deepEqual(fills, ['first turn', 'first turn']);
  assert.equal(clicks, 1);
  assert.equal(draft, '');
});

test('reference preparation leaves a different draft alone', async () => {
  let fills = 0;
  const editor = {fill: async () => { ++fills; }, innerText: async () => 'other'};
  await assert.rejects(sendReferenceSeed(editor, {}, 'seed'), /changed the unsent seed/);
  assert.equal(fills, 1);
});

test('navigation failures preserve the reason without recording the launch ticket', async () => {
  const url = 'http://localhost/?token=fixture-ticket';
  for (const [name, detail, reason, closed = false] of [
    ['TimeoutError', 'Timeout 30000ms exceeded', 'timeout'],
    ['Error', 'net::ERR_CONNECTION_REFUSED', 'net::ERR_CONNECTION_REFUSED'],
    ['Error', 'other failure', 'request failed'],
    ['Error', 'Target page, context or browser has been closed', 'page closed', true],
  ]) {
    const page = {isClosed: () => closed, goto: async () => { throw Object.assign(Error(`${detail} at ${url}`), {name}); }};
    await assert.rejects(openIdleWorkbench(page, url, false, false), {
      message: `Shell navigation failed (${reason})`,
    });
  }
});
