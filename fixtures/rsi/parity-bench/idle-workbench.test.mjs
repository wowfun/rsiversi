import assert from 'node:assert/strict';
import test from 'node:test';
import { fillReferenceSeed, openIdleWorkbench } from './idle-workbench.mjs';

test('reference preparation restores a discarded seed without submitting it', async () => {
  const fills = [];
  let draft;
  const editor = {
    fill: async value => { fills.push(value); draft = fills.length === 1 ? '' : value; },
    innerText: async () => draft,
  };
  await fillReferenceSeed(editor, {isEnabled: async () => Boolean(draft)}, 'first turn');
  assert.deepEqual(fills, ['first turn', 'first turn']);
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
