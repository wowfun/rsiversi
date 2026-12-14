import assert from 'node:assert/strict';
import test from 'node:test';
import { closeReferenceDesktop } from './shell-process.mjs';

test('reference shutdown confirms only the isolated application quit prompt', async () => {
  const forwarded = [];
  const dialog = { showMessageBox: async (...args) => { forwarded.push(args); return {response:1}; } };
  const other = { message:'Save changes?', buttons:['Quit','Cancel'] };
  let prompts;
  const owner = {};
  let closed = false;
  await closeReferenceDesktop({
    evaluate(fn, labels) {
      prompts = labels.map(([message, ...buttons]) => ({message, buttons}));
      fn({dialog}, labels);
    },
    async close() {
      assert.deepEqual(prompts.map(p => p.buttons), [['Quit','Cancel'], ['退出','取消']]);
      const [quit] = prompts;
      const reversed = { ...quit, buttons:['Cancel','Quit'] };
      for (const args of [[owner, quit], [other], [reversed]]) {
        assert.equal((await dialog.showMessageBox(...args)).response, 1);
      }
      for (const question of prompts) {
        assert.equal((await dialog.showMessageBox(question)).response, 0);
      }
      assert.deepEqual(forwarded, [[owner,quit], [other], [reversed]]);
      closed = true;
    },
  });
  assert(closed);
});
