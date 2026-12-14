import assert from 'node:assert/strict';
import test from 'node:test';
import { desktopPage } from './desktop-workbench.mjs';
import { waitForDefaultWorkspace } from './idle-workbench.mjs';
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

test('an empty Electron profile defers credentials before entering the workbench', async () => {
  let step = 0;
  const welcome = {
    locator(selector) {
      return {
        first() { return this; },
        isVisible: () => selector === '#entry-actions #api-key',
        click() {
          assert.equal(selector, ['#entry-actions #api-key', '#key-actions #skip-key'][step++]);
        },
      };
    },
    getByRole() { return {isVisible: () => false}; },
  };
  const ready = {
    ...welcome,
    locator(selector) {
      return { first() { return this; }, isVisible: () => selector === '[data-composer-input]' };
    },
  };
  let probes = 0;
  const app = { windows() {
    assert.ok(++probes <= 3);
    return [step === 2 ? ready : welcome];
  }};
  assert.equal(await desktopPage(app), ready);
  assert.equal(await desktopPage(app), ready);
  assert.equal(step, 2);
});

test('composer restoration can follow first paint with the sidebar closed', async () => {
  const title = '默认工作区';
  let visible = false;
  const selected = {
    waitFor() { visible = true; },
    innerText() { assert(visible); return title; },
  };
  const page = {
    getByRole(role, {name}) {
      assert.equal(role, 'button');
      assert.match('选择工作区', name);
      return { filter({hasText}) { assert.match(title, hasText); return selected; } };
    },
  };
  assert.equal(await waitForDefaultWorkspace(page), title);
});
