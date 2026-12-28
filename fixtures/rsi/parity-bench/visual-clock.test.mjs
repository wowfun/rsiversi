import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { test } from 'node:test';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { installVisualClock } from './visual-clock.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('static clocks cover explicit event dates without changing instant values or elapsed time', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage({timezoneId:'UTC'});
  const start = new Date();
  start.setUTCHours(0, 0, 0, 0);
  start.setUTCMinutes(-1);
  await installVisualClock(page, start.getTime());
  await page.goto('data:text/html,<iframe src="about:blank"></iframe>');
  const clocks = await page.evaluate(() => {
    const time = Date.now();
    const parts = d => [d.getFullYear(), d.getMonth(), d.getDate(), d.getHours(), d.getMinutes(), d.getSeconds()];
    const sent = new Date(time + 60_000);
    return {
      now: parts(new Date()),
      sent: parts(sent),
      iso: sent.toISOString(),
      elapsed: sent - time,
      old: new Date(time - 60_000).getMinutes(),
      future: new Date(time + 86_400_000 * 2 + 60_000).getMinutes(),
      guest: new frames[0].Date(time + 60_000).getMinutes(),
    };
  });
  assert.deepEqual(clocks.sent, clocks.now);
  assert.equal(clocks.iso, new Date(start.getTime() + 60_000).toISOString());
  assert.equal(clocks.elapsed, 60_000);
  assert.equal(clocks.old, 58);
  assert.equal(clocks.future, 0);
  assert.equal(clocks.guest, 0);
});
