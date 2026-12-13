import { closePaired, paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, boundedRun } from '../web-product/service.mjs';
import { readLanguageResult } from './read-result.mjs';
import { chooseConversationAction, connectWithDeviceReceipt, registerWorkspace, launchBrowserOptions, waitForWorkbench } from '../web-product/workbench-browser.mjs';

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
    foregroundHost: true,
    configure: async ({ config, workspace }) => {
      const result = boundedRun('python3', [resolve('fixtures/rsi/lsp/prepare.py'), workspace, join(config, 'host-profiles/fixture/host.profile.toml'), analyzer]);
      position = JSON.parse(result.stdout);
    },
  });

  const browser = await engine.launch(launchBrowserOptions());
  let page;
  const errors = [];
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, locale: 'en-US', viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(45_000);
    page.on('pageerror', e => errors.push(e.message));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} language`));

    const workspace = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('[data-action="select-blank-workspace"]').selectOption(workspace.id);
    await page.locator('.rsi-new-session').click();
    await page.locator('.rsi-session-item.is-active[data-session-id]').waitFor();
    await chooseConversationAction(page, '[data-action="service-extensions"]');
    const dialog = page.getByRole('dialog');
    const button = name => dialog.getByRole('button', {name, exact: true});
    const result = (expect, previous) => page.evaluate(readLanguageResult, {expect, previous});
    async function query(name) {
      await dialog.getByLabel('Line', {exact:true}).fill(String(position.line));
      await dialog.getByLabel('Column', {exact:true}).fill(String(position.column));
      await button(name).click();
    }
    const shot = file => page.screenshot({path: join(report, file + '.png')});
    await button('Code intelligence').click();
    await query('Find definition');
    await result('definition');
    await button('Open src/main.rs:2 (UTF-16 column 12)').click();
    const definition = await result('source');
    assert.equal(definition.location, position.definition);
    await shot('definition');
    await page.setViewportSize({ width: 430, height: 900 });
    await shot('definition-narrow');
    assert(await dialog.evaluate(d => document.documentElement.scrollWidth <= innerWidth + 1 &&
      [d, d.querySelector('fieldset')].every(el => el.scrollWidth <= el.clientWidth + 1)));
    await button('New language query').click();
    await query('Read hover');
    await result('hover');
    await shot('hover');
    await button('New language query').click();
    await query('Find references');
    const first = (await result('references')).locations;
    const path = join(service.workspace, 'src/main.rs');
    const original = await readFile(path);
    let second, rejected;
    try {
      await writeFile(path, 'x'.repeat(1024 * 1024 + 1));
      await button('More locations').click();
      second = (await result('references', first)).locations;
      await shot('cached-page');
      await button('Repeat query').click();
      rejected = await result('rejected');
      await shot('repeat-error');
    } finally {
      await writeFile(path, original);
    }
    await button('Repeat query').click();
    await result('references');
    await button('Back').click();
    assert(await button('Code intelligence').evaluate(el => document.activeElement === el));
    await page.keyboard.press('Escape');
    await page.locator('[data-action="conversation-actions"]:focus').waitFor();
    assert.deepEqual(await readFile(path), original);
    assert.equal(service.provider.requests.length, 0);
    assert.deepEqual(errors, []);
    results.push({
      browser: name,
      version: browser.version(),
      server: position.version,
      status: 'passed',
      ...definition, pages:[first, second], ...rejected, restored:true,
      provider_requests: 0,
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
await closePaired();
console.log(JSON.stringify(results));
