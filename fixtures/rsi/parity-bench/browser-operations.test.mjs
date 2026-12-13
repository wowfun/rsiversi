import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import test from 'node:test';
import {launchBrowserOptions} from '../web-product/workbench-browser.mjs';
import {observeBrowserOperations, readBrowserCalls} from './browser-operations.mjs';

const {chromium} = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('browser intervals isolate document, child frame and dedicated worker calls', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  await observeBrowserOperations(page);
  await page.route('https://benchmark.invalid/', route => route.fulfill({
    contentType:'text/html', body:'<iframe src="https://child.invalid/"></iframe>',
  }));
  await page.route('https://child.invalid/', route => route.fulfill({
    contentType:'text/html', body:'<script>new TextEncoder().encode("child")</script>',
  }));
  await page.goto('https://benchmark.invalid/');
  const created = page.waitForEvent('worker');
  await page.evaluate(() => {
    const script = new Blob(['self.onmessage = () => {}'], {type:'text/javascript'});
    window.worker = new Worker(URL.createObjectURL(script));
  });
  const worker = await created;
  const initial = await readBrowserCalls(page);
  assert.equal(initial.frames.length, 1);
  assert.equal(initial.frames[0]['TextEncoder.encode'], 1);
  assert.equal(initial.document['TextEncoder.encode'], 0);
  assert.equal(initial.workers[0]['Storage.setItem'], null);
  assert.equal(initial.workers[0]['JSON.parse'], 0);

  assert.equal(await page.evaluate(() => JSON.parse(JSON.stringify('界'))), '界');
  assert.equal(await page.frames()[1].evaluate(() => atob(btoa('roundtrip'))), 'roundtrip');
  assert.equal(await worker.evaluate(() => decodeURIComponent(encodeURIComponent('文'))), '文');
  const {document, frames: [frame], workers: [calls]} = await readBrowserCalls(page);
  assert.equal(document['JSON.stringify'], 1);
  assert.equal(document['JSON.parse'], 1);
  assert.equal(document.atob, 0);
  assert.equal(frame.atob, 1);
  assert.equal(frame.btoa, 1);
  assert.equal(frame['TextEncoder.encode'], 0);
  assert.equal(frame.encodeURIComponent, 0);
  assert.equal(calls.encodeURIComponent, 1);
  assert.equal(calls.decodeURIComponent, 1);
  const empty = await readBrowserCalls(page);
  for (const interval of [empty.document, ...empty.frames, ...empty.workers]) {
    assert(Object.values(interval).every(value => value === 0 || value === null));
  }

  const closed = worker.waitForEvent('close');
  await page.evaluate(() => window.worker.terminate());
  await closed;
  assert.deepEqual((await readBrowserCalls(page)).workers, []);
});
