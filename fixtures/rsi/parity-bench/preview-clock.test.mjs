import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import test from 'node:test';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { installNativePreviewClock, nativePreviewElapsed } from './preview-clock.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('an early HTML payload waits for a loaded child with visible width', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  page.setDefaultTimeout(5_000);
  await page.addInitScript(installNativePreviewClock);
  const origin = 'http://preview.invalid';
  const deferred = Promise.withResolvers();
  // Hold DOMContentLoaded in the outer frame while its child becomes ready.
  await page.route(origin + '/tail.js', route => deferred.resolve(route));
  await page.route(origin + '/preview-local.html', route => route.fulfill({
    contentType: 'text/html',
    body: `<!doctype html><iframe class="html-sandbox-host" aria-busy="true" sandbox></iframe>
      <script>
        addEventListener('message', e => {
          if (e.source === parent && e.data.name) document.body.dataset.file = e.data.name;
        });
      </script>
      <script defer src="/tail.js"></script>`,
  }));
  await page.setContent('<button>Open</button><section class="rsi-dock-host"><div class="rsi-file-viewer"></div></section>');
  await page.evaluate(installNativePreviewClock);
  await page.evaluate(origin => {
    window.__armNativePreview('sample.html', true);
    document.querySelector('button').onclick = () => {
      const frame = document.createElement('iframe');
      frame.sandbox = 'allow-scripts';
      frame.src = origin + '/preview-local.html';
      document.querySelector('.rsi-file-viewer').append(frame);
    };
  }, origin);
  await page.getByRole('button').click();
  const script = await deferred.promise;
  const frame = page.frame({url: origin + '/preview-local.html'});
  await frame.waitForFunction(() => document.readyState === 'interactive');
  await page.evaluate(() => document.querySelector('iframe').contentWindow.postMessage({name:'sample.html'}, '*'));
  await frame.waitForFunction(() => document.body.dataset.file === 'sample.html');
  const phases = await frame.evaluate(async () => {
    const child = document.querySelector('iframe');
    const paint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    await paint();
    const busy = !!window.__previewFrame;
    child.hidden = true;
    child.setAttribute('aria-busy', 'false');
    await paint();
    const hidden = !!window.__previewFrame;
    child.hidden = false;
    await paint();
    return {busy, hidden, shown:window.__previewFrame?.name, ready:document.readyState};
  });
  await script.fulfill({body:'',contentType:'application/javascript'});
  assert.deepEqual(phases, {busy:false, hidden:false, shown:'sample.html', ready:'interactive'});
  await nativePreviewElapsed(page);
});
