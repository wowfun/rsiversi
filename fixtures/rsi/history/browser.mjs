import { paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, waitUntil } from '../web-product/service.mjs';
import {
  connectWithDeviceReceipt,
  createWorkspaceSession,
  isSessionSettled,
  searchConversationHistory,
  submitSessionPrompt,
} from '../web-product/workbench-browser.mjs';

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
    const { sessionId: source, workspace } = await createWorkspaceSession(page, service.workspace);

    const text = 'archived anchor 中文🦀材料';
    await submitSessionPrompt(page, source, text);
    await waitUntil(async () => {
      return service.provider.requests.length >= 1 && (await isSessionSettled(page, source));
    }, 'history turn settled');

    const searchResult = await searchConversationHistory(page, workspace.workspaceKey, source, 'anchor');
    assert.equal(searchResult?.kind, 'hits', JSON.stringify(searchResult));
    assert((searchResult?.hits ?? []).length > 0, 'expected lexical history hit');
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
