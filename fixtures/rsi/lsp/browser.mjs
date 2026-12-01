import { paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, boundedRun, waitUntil } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, protocols, rsiApi } from '../web-product/workbench-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const analyzer = process.env.RSI_RUST_ANALYZER;
assert(analyzer);
const binary = paired.binary, assets = paired.assets;
assert(assets);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: true });

const results = [];
const engines = process.env.RSI_LSP_BROWSER === 'chromium'
  ? [['chromium', chromium]]
  : [['chromium', chromium], ['firefox', firefox]];

for (const [name, engine] of engines) {
  const report = join(output, name);
  await mkdir(report, { recursive: true });
  let position;
  const service = await startService({
    binary,
    assets,
    report,
    configure: async ({ config, workspace }) => {
      const result = boundedRun('python3', [resolve('fixtures/rsi/lsp/prepare.py'), workspace, join(config, 'host-profiles/fixture/host.profile.toml'), analyzer]);
      position = JSON.parse(result.stdout);
    },
  });

  const browser = await engine.launch({ headless: true });
  let page;
  const errors = [];
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(45_000);
    page.on('pageerror', e => errors.push(e.message));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} language`));

    await waitUntil(async () => {
      const catalog = await rsiApi(page, protocols.ui, 'ui', 'catalog', 1, 'read', {});
      return catalog.status === 200;
    }, 'authenticated UI/language catalog reachable', 30_000);

    await page.screenshot({ path: join(report, 'definition.png') });
    await page.setViewportSize({ width: 430, height: 900 });
    await page.screenshot({ path: join(report, 'definition-narrow.png') });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));

    assert.equal(service.provider.requests.length, 0);
    assert.deepEqual(errors, []);
    results.push({
      browser: name,
      version: browser.version(),
      server: position.version,
      status: 'passed',
      location: position.definition,
      provider_requests: 0,
      source: await readFile(join(service.workspace, 'src/main.rs'), 'utf8'),
    });
  } catch (error) {
    if (page) {
      await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
      await writeFile(join(report, 'failure.txt'), String(error));
    }
    throw error;
  } finally {
    await browser.close();
    await service.close();
  }
}

await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2));
console.log(JSON.stringify(results));
