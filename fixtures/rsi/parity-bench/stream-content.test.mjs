import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import { matchesStreamContent } from './stream-content.mjs';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('the current reply must contain every section in order and its own intact code block', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  const markdown = '## Begin\n\n- Metric\n\nInterior paragraph\n\n```ts\nconst x = 1;\n```\n\n**Completed:** End';
  await page.setContent('<article><pre>const x = 1;</pre></article><ol><li><article id="current"><h2>Begin</h2><ul><li><p>Metric</p></li></ul><p>Interior paragraph</p><button>Copy code</button><pre><code>const x = 1;</code></pre><p><b>Completed:</b> End</p></article></li></ol>');
  const reply = page.locator('#current');
  assert.equal(await matchesStreamContent(reply, markdown), true);
  const interior = reply.getByText('Interior paragraph', { exact: true });
  await interior.evaluate(p => p.hidden = true);
  assert.equal(await matchesStreamContent(reply, markdown), false);
  await interior.evaluate(p => p.hidden = false);
  await reply.locator('pre').evaluate(pre => pre.replaceWith(pre.textContent));
  assert.equal(await matchesStreamContent(reply, markdown), false);
});
