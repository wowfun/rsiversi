import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import { png } from '../web-product/png.mjs';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { previewFloor } from './preview-floor.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('preview floors read exactly the selected file once and lay out its minimum target', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const context = await browser.newContext();
  const product = await context.newPage();
  // Chromium reports both tabs as visible and focused even when it throttles one.
  const resumed = t.mock.method(product, 'bringToFront');
  const files = {
    'a-diff-target.ts': Buffer.from('a small diff'),
    'report.pdf': Buffer.from('%PDF-1.4'),
    'summary.html': Buffer.from('<html>Hello!</html>'),
    'tile.png': png(96, 54, [44, 25, 157, 255]),
    'empty.pdf': Buffer.alloc(0),
  };
  const reads = [];
  const floor = await previewFloor(product, name => {
    reads.push(name);
    return files[name];
  });
  const [, page] = context.pages();
  assert.equal(resumed.mock.callCount(), 1);
  const foreground = t.mock.method(page, 'bringToFront');
  const requests = [];
  page.on('request', request => requests.push(new URL(request.url()).pathname));
  for (const [mode, file] of [
    ['unified_diff','a-diff-target.ts'], ['split_diff','a-diff-target.ts'],
    ['pdf','report.pdf'], ['html','summary.html'], ['png','tile.png'],
  ]) {
    const before = foreground.mock.callCount();
    const elapsed = await floor.sample(mode,file);
    assert.equal(foreground.mock.callCount(), before + 1);
    assert.equal(resumed.mock.callCount(), before + 2);
    assert(elapsed > 0 && Number.isFinite(elapsed));
    assert.deepEqual(reads.splice(0), [file]);
    assert.deepEqual(requests.splice(0).filter(path=>path.startsWith('/')), ['/sample']);
    if (mode === 'png') {
      assert.equal(await page.locator('img').evaluate(image => image.naturalWidth), 96);
    } else {
      const target = mode === 'html' ? page.frameLocator('iframe').locator('body') : page.locator('pre');
      assert.equal(await target.textContent(), String(files[file].length));
    }
  }
  await assert.rejects(floor.sample('pdf','empty.pdf'), /Missing fixture bytes/);
  await floor.close();
  assert.deepEqual(context.pages(), [product]);
});
