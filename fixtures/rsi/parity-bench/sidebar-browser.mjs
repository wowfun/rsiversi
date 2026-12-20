import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { finishFixture } from '../web-product/cleanup.mjs';
import { startService } from '../web-product/service.mjs';
import {
  chooseConversationAction,
  connectWithLocalLaunch,
  fixtureDefaultWorkspace,
  launchBrowserOptions,
} from '../web-product/workbench-browser.mjs';
import { navigateShell, sendReferenceSeed } from './idle-workbench.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;

await mkdir(report, { recursive: true });
const fixtureServer = createServer((req, res) => {
  const match = /^\/page-(\d+)$/.exec(req.url ?? '');
  const id = match ? match[1] : '0';
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Page ${id}</title></head>` +
    `<body><h1>BROWSER_PAGE_ROUND_${id}</h1><p>Deterministic sidebar browser benchmark page ${id}.</p></body></html>`;
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
  res.end(html);
});
fixtureServer.listen(0, '127.0.0.1');
await once(fixtureServer, 'listening');
const pageOrigin = `http://127.0.0.1:${fixtureServer.address().port}`;

function armBrowserNavTimer(page, targetUrl) {
  return page.evaluate(url => {
    window.__browserNavSample = new Promise((resolve, reject) => {
      const onKey = event => {
        if (event.key !== 'Enter') return;
        window.removeEventListener('keydown', onKey, true);
        const start = performance.now();
        const onLoad = loadEvent => {
          const target = loadEvent.target;
          if (!(target instanceof HTMLIFrameElement)) return;
          if (!target.matches('iframe.rsi-browser-frame, iframe[data-sidebar-browser-frame="iframe"]')) return;
          if (target.src !== url) return;
          document.removeEventListener('load', onLoad, true);
          clearTimeout(timer);
          requestAnimationFrame(() => resolve(performance.now() - start));
        };
        const timer = setTimeout(() => {
          document.removeEventListener('load', onLoad, true);
          reject(Error(`sidebar browser iframe load timed out for ${url}`));
        }, 30_000);
        document.addEventListener('load', onLoad, true);
      };
      window.addEventListener('keydown', onKey, true);
    });
  }, targetUrl);
}

let service;
let provider;
let shell;
let browser;
let failure;
try {
  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({ locale: 'en', viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  if (native) {
    service = await startService({ binary, assets, report, localWeb: true, defaultWorkspace: true });
    await connectWithLocalLaunch(page, service.launchUrl);
    await fixtureDefaultWorkspace(page, service.home);
    await page.locator('textarea[name="prompt"]').fill('Seed sidebar browser session');
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });
    await page.locator('[data-action="conversation-actions"]').click();
    const toggle = page.locator('.rsi-topbar :popover-open [data-action="toggle-web-browser"]');
    if (/Enable/.test((await toggle.textContent()) ?? '')) await toggle.click();
    else await page.keyboard.press('Escape');
    await chooseConversationAction(page, '[data-action="new-browser-tab"]');
  } else {
    await configureReferenceWorkspace(home, { disableTitleLlm: true, enableSidebarBrowser: true });
    provider = await messagesProvider();
    shell = launchShell({
      product, home, reference,
      environment: { DEEPSEEK_API_KEY: 'isolated-fixture-secret', DEEPSEEK_BASE_URL: provider.origin },
    });
    const ticket = await shell.ticket;
    await navigateShell(page, ticket);
    const consent = page.getByRole('button', { name: 'Continue', exact: true });
    await page.addLocatorHandler(consent, button => button.click(), { times: 1 });
    const editor = page.locator('[data-composer-input][contenteditable="true"]');
    await editor.waitFor();
    const send = page.getByRole('button', { name: 'Send message', exact: true });
    await sendReferenceSeed(editor, send, 'Seed sidebar browser session');
    await page.getByRole('button', { name: 'Stop generating', exact: true }).waitFor({ state: 'hidden' });
    const openRight = page.getByRole('button', { name: 'Open right sidebar', exact: true });
    if (await openRight.isVisible().catch(() => false)) await openRight.click();
    await page.locator('[data-sidebar-right-guide-entry="browser"]').first().click();
  }

  const address = native
    ? page.locator('.rsi-browser-address').first()
    : page.getByPlaceholder(/HTTP\(S\)/i).first();
  await address.waitFor();
  const frameLocator = native
    ? page.locator('iframe.rsi-browser-frame').first().contentFrame()
    : page.locator('iframe[data-sidebar-browser-frame="iframe"]').first().contentFrame();

  const samples = [];
  let equivalent = true;
  for (let round = 0; round < ROUNDS; round++) {
    const targetUrl = `${pageOrigin}/page-${round}`;
    const expected = `BROWSER_PAGE_ROUND_${round}`;
    await address.fill(targetUrl);
    await armBrowserNavTimer(page, targetUrl);
    await address.press('Enter');
    const elapsed = await page.evaluate(() => window.__browserNavSample);
    await frameLocator.locator('h1').filter({ hasText: expected }).waitFor();
    const heading = await frameLocator.locator('h1').textContent();
    if (round >= WARMUP) {
      samples.push(elapsed);
      equivalent &&= heading === expected;
    }
    assert.equal(heading, expected);
  }
  await writeFile(
    join(report, 'result.json'),
    JSON.stringify({ product, browser: browser.version(), samples_ms: samples, work_equivalent: equivalent }, null, 2),
  );
} catch (error) {
  failure = error;
  throw error;
} finally {
  fixtureServer.close();
  await finishFixture(failure, () => browser?.close(), () => shell?.close(), () => provider?.close(), () => service?.close());
}
