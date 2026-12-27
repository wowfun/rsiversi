import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { chromium } from '../web-product/node_modules/playwright/index.mjs';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { measureMemoryFloor, measureWorkflowFloor, startWorkflowFloor } from './workflow-floor.mjs';

test('the shared window uses one held exchange and acknowledges only after visible preview', async t => {
  const corpus = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
  const started = performance.now();
  const floor = await startWorkflowFloor({locale:'zh-CN',theme:'dark'});
  t.after(() => floor.close());
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  const requested = [];
  page.on('request', request => requested.push(new URL(request.url()).pathname));
  await page.goto(floor.ticket);
  const {driver_settled, driver} = await measureWorkflowFloor(page, corpus, async () => {
    assert.equal(await page.locator('html').getAttribute('lang'), 'zh-CN');
    assert.equal(await page.locator('html').getAttribute('data-theme'), 'dark');
    assert.equal(await page.locator('#reply').textContent(), corpus.waiting);
    assert.equal(await page.locator('#preview').textContent(), corpus.contents);
    assert.equal((await fetch(new URL('/durable', floor.ticket), {method:'POST'})).ok, false);
    floor.release();
  }, () => performance.now() - started);
  assert(driver > driver_settled && driver_settled > 0);
  assert.deepEqual(requested, ['/', '/steps.mjs', '/launch', '/turn', '/durable']);
});

test('memory uses the same minimal window and holds only the active stream through sampling', async t => {
  const corpus = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  for (const active of [false, true]) {
    const floor = await startWorkflowFloor();
    const page = await browser.newPage();
    const paths = [];
    page.on('request', request => paths.push(new URL(request.url()).pathname));
    try {
      await page.goto(floor.ticket);
      const result = await measureMemoryFloor(page,active && corpus,floor.release, async () => {
        assert.equal(await page.locator('#stop').isVisible(), active);
        assert.equal(await page.locator('#reply').textContent(), active ? corpus.waiting : '');
        assert.equal(await page.locator('#preview').textContent(), active ? corpus.contents : '');
        return active;
      });
      assert.equal(result,active);
      assert.equal(await page.locator('#stop').isVisible(),false);
      if (active) assert((await page.locator('#reply').textContent()).includes(corpus.released));
      assert.deepEqual(paths, ['/', '/steps.mjs', '/launch', ...(active ? ['/turn'] : [])]);
    } finally {
      await page.close();
      await floor.close();
    }
  }
});
