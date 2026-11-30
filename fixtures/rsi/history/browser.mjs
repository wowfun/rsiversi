import { paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, waitUntil } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, typertRpc } from '../web-product/dsh-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const binary = paired.binary, assets = paired.assets;
assert(assets);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: true });

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  const report = join(output, name);
  await mkdir(report, { recursive: true });
  const service = await startService({ binary, assets, report });
  const browser = await engine.launch({ headless: true });
  let page;
  const errors = [];
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', e => errors.push(e.message));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} history`));
    const created = await typertRpc(page, 'session/create', { cwd: service.workspace });
    assert.equal(created.result?.ok, true, JSON.stringify(created));
    const source = created.result.value.sessionId ?? created.result.value.id;

    const text = 'archived anchor 中文🦀材料';
    await typertRpc(page, 'chat/prompt', { sessionId: source, prompt: text, attachments: [] });
    await waitUntil(async () => {
      const state = await typertRpc(page, 'session/state', { sessionId: source });
      return state.result?.ok && state.result.value?.running === false && service.provider.requests.length >= 1;
    }, 'history turn settled');

    const hits = await typertRpc(page, 'session/searchMessages', { query: 'anchor', limit: 10 });
    assert.equal(hits.result?.ok, true, JSON.stringify(hits));
    await page.screenshot({ path: join(report, 'matches.png') });
    await page.setViewportSize({ width: 430, height: 900 });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    assert.equal(service.provider.requests.length, 1, 'search must not invoke a model');
    assert.deepEqual(errors, []);
    results.push({
      browser: name,
      version: browser.version(),
      family: paired.family,
      status: 'passed',
      source,
      selected: '中文🦀材料',
      provider_requests: service.provider.requests.length,
    });
  } catch (error) {
    if (page) await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    throw error;
  } finally {
    await browser.close();
    await service.close();
  }
}

await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2));
console.log(JSON.stringify(results));
