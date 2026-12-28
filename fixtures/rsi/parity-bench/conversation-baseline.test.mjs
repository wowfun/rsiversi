import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { measureConversationOpen, measureTrajectorySwitch } from './conversation-open.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('each saved-session click is followed by one bare loopback reply, each tab by one blank paint', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const context = await browser.newContext();
  const page = await context.newPage();
  const last = 'Storage corpus turn 240';
  const answer = 'Reviewed: ' + last;
  const html = `<!doctype html>
    <button>New Session</button>
    <button data-session-id="seed" onclick="this.ariaCurrent='page'; document.querySelector('p').textContent='${answer}'">Saved</button>
    <button role="tab" aria-selected="true" onclick="reset()">Chat</button>
    <button role="tab" aria-selected="false" onclick="show()">Trajectory</button>
    <p></p><div data-conversation-scroll></div>
    <script>
      const [chat, trajectory] = document.querySelectorAll('[role=tab]');
      const viewport = document.querySelector('[data-conversation-scroll]');
      function reset() {
        viewport.replaceChildren();
        chat.ariaSelected = 'true';
        trajectory.ariaSelected = 'false';
      }
      function show() {
        chat.ariaSelected = 'false';
        trajectory.ariaSelected = 'true';
        viewport.innerHTML = '<div class="rsi-transcript" aria-labelledby="rsi-tab-trajectory"><article data-entry-id>${last}</article></div>';
      }
      document.querySelector('button').onclick = () => {document.querySelector('p').replaceChildren()};
    </script>`;
  await page.goto('data:text/html,' + encodeURIComponent(html));
  const row = page.locator('[data-session-id]');
  const events = [];
  context.on('request', request => {
    if (request.url().startsWith('http:') && !request.isNavigationRequest()) events.push(new URL(request.url()).pathname);
  });
  const { open_ms, floor_samples_ms } = await measureConversationOpen(page, row, answer, () => events.push('ready'));
  assert.deepEqual(events, Array(7).fill(['ready', '/answer']).flat());
  const switched = await measureTrajectorySwitch(page, last, 'native', row);
  for (const values of [open_ms, floor_samples_ms, switched.switch_ms, switched.floor_samples_ms]) {
    assert.equal(values.length, 7);
    assert(values.every(ms => Number.isFinite(ms) && ms > 0));
  }
  assert.equal(context.pages().length, 1);
  assert.equal(await row.getAttribute('aria-current'), 'page');
});
