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
const STEPS_PER_ROUND = 16;

await mkdir(report, { recursive: true });
const fixtureServer = createServer((req, res) => {
  const match = /^\/page-([\d-]+)$/.exec(req.url ?? '');
  const id = match ? match[1] : '0';
  const heading = `BROWSER_PAGE_ROUND_${id}`;
  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Page ${id}</title></head>` +
    `<body><h1>${heading}</h1><p>Deterministic sidebar browser benchmark page ${id}.</p>` +
    `<script>parent.postMessage({rsiBenchHeading:${JSON.stringify(heading)}},'*');</script></body></html>`;
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
  res.end(html);
});
fixtureServer.on('connection', sock => sock.setNoDelay(true));
fixtureServer.listen(0, '127.0.0.1');
await once(fixtureServer, 'listening');
const pageOrigin = `http://127.0.0.1:${fixtureServer.address().port}`;

const floorHostServer = createServer((_req, res) => {
  res.writeHead(200, {
    'content-type': 'text/html; charset=utf-8',
    'content-security-policy': "default-src 'self' 'unsafe-inline'; frame-src *",
  });
  res.end(
    '<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Floor</title></head>' +
    '<body style="margin:0"><form id="rsi-floor-form" style="display:flex"><input id="rsi-floor-addr" type="text" style="flex:1;min-width:0"></form>' +
    '<div id="rsi-floor-busy" aria-busy="false">' +
    '<iframe id="rsi-floor-iframe" referrerpolicy="no-referrer" ' +
    'sandbox="allow-scripts allow-forms allow-same-origin allow-popups allow-popups-to-escape-sandbox" ' +
    'style="width:480px;height:820px;border:0"></iframe></div></body></html>',
  );
});
floorHostServer.on('connection', sock => sock.setNoDelay(true));
floorHostServer.listen(0, '127.0.0.1');
await once(floorHostServer, 'listening');
const floorHostOrigin = `http://127.0.0.1:${floorHostServer.address().port}`;

function runNavigationSequence(page, addrSelector, steps) {
  return page.evaluate(({ addrSel, steps }) => {
    const addr = document.querySelector(addrSel);
    if (!(addr instanceof HTMLInputElement) || !addr.form) {
      throw Error(`sidebar browser address input/form missing for ${addrSel}`);
    }
    const setNativeValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    const selector = 'iframe.rsi-browser-frame, iframe[data-sidebar-browser-frame="iframe"], iframe#rsi-floor-iframe';
    let knownFrame = document.querySelector(selector);
    const knownBusy = knownFrame?.closest('[aria-busy]') ?? null;

    const tick = () => new Promise(resolve => {
      const ch = new MessageChannel();
      ch.port1.onmessage = () => resolve();
      ch.port2.postMessage(null);
    });
    const navigateOne = async ({ url, expected }) => {
      const start = performance.now();
      for (let idx = 1; idx <= url.length; idx++) {
        setNativeValue.call(addr, url.slice(0, idx));
        addr.dispatchEvent(new Event('input', { bubbles: true }));
        await tick();
      }
      return await new Promise((resolve, reject) => {
        let frameLoaded = false;
        let headingMatched = false;
        let resolved = false;
        let obs;
        const finish = () => {
          if (resolved || !frameLoaded || !headingMatched) return;
          const frame = (knownFrame?.isConnected ? knownFrame : null) ?? document.querySelector(selector);
          if (!(frame instanceof HTMLIFrameElement) || frame.src !== url || !frame.isConnected) return;
          const busyEl = knownBusy?.isConnected ? knownBusy : frame.closest('[aria-busy]');
          if (busyEl?.getAttribute('aria-busy') === 'true') return;
          resolved = true;
          document.removeEventListener('load', onLoad, true);
          window.removeEventListener('message', onMsg);
          obs?.disconnect();
          clearTimeout(timer);
          resolve({ elapsed: performance.now() - start, headingMatched });
        };
        const onMsg = msgEvent => {
          if (msgEvent.data?.rsiBenchHeading === expected) {
            headingMatched = true;
            queueMicrotask(finish);
          }
        };
        const onLoad = loadEvent => {
          const target = loadEvent.target;
          if (!(target instanceof HTMLIFrameElement)) return;
          if (target !== knownFrame && !target.matches(selector)) return;
          if (target.src !== url) return;
          knownFrame = target;
          frameLoaded = true;
          queueMicrotask(finish);
        };
        window.addEventListener('message', onMsg);
        obs = new MutationObserver(finish);
        if (knownBusy) {
          obs.observe(knownBusy, { attributes: true, attributeFilter: ['aria-busy'] });
        } else {
          obs.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ['aria-busy'] });
        }
        const timer = setTimeout(() => {
          document.removeEventListener('load', onLoad, true);
          window.removeEventListener('message', onMsg);
          obs.disconnect();
          reject(Error(`sidebar browser iframe load timed out for ${url}`));
        }, 30_000);
        document.addEventListener('load', onLoad, true);
        addr.form.requestSubmit();
      });
    };

    return (async () => {
      let total = 0;
      let allMatched = true;
      for (const step of steps) {
        const { elapsed, headingMatched } = await navigateOne(step);
        total += elapsed;
        allMatched &&= headingMatched;
      }
      return { total, allMatched };
    })();
  }, { addrSel: addrSelector, steps });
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
    await chooseConversationAction(page, '[data-action="toggle-web-browser"]');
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

  const addrSelector = native ? '.rsi-browser-address' : 'input[placeholder*="HTTP(S)" i]';
  const samples = [];
  let equivalent = true;
  let lastExpected = '';
  for (let round = 0; round < ROUNDS; round++) {
    const steps = [];
    for (let step = 0; step < STEPS_PER_ROUND; step++) {
      const id = `${round}-${step}`;
      const expected = `BROWSER_PAGE_ROUND_${id}`;
      lastExpected = expected;
      steps.push({ url: `${pageOrigin}/page-${id}`, expected });
    }
    const { total, allMatched } = await runNavigationSequence(page, addrSelector, steps);
    assert.equal(allMatched, true);
    if (round >= WARMUP) {
      samples.push(total);
      equivalent &&= allMatched;
    }
  }
  const frameLocator = native
    ? page.locator('iframe.rsi-browser-frame').first().contentFrame()
    : page.locator('iframe[data-sidebar-browser-frame="iframe"]').first().contentFrame();
  const finalHeading = await frameLocator.locator('h1').textContent();
  assert.equal(finalHeading, lastExpected);
  equivalent &&= finalHeading === lastExpected;

  const floorSamples = [];
  await page.goto(`${floorHostOrigin}/`, { waitUntil: 'domcontentloaded' });
  await page.evaluate(() => {
    const form = document.getElementById('rsi-floor-form');
    const addr = document.getElementById('rsi-floor-addr');
    const busy = document.getElementById('rsi-floor-busy');
    const frame = document.getElementById('rsi-floor-iframe');
    frame.addEventListener('load', () => busy.setAttribute('aria-busy', 'false'));
    form.addEventListener('submit', ev => {
      ev.preventDefault();
      busy.setAttribute('aria-busy', 'true');
      frame.src = addr.value;
      try { localStorage.setItem('__rsi_floor_nav', JSON.stringify([{ title: '127.0.0.1', url: addr.value }])); } catch {}
    });
  });
  for (let round = 0; round < ROUNDS; round++) {
    const steps = [];
    for (let step = 0; step < STEPS_PER_ROUND; step++) {
      const id = `100-${round}-${step}`;
      steps.push({ url: `${pageOrigin}/page-${id}`, expected: `BROWSER_PAGE_ROUND_${id}` });
    }
    const { total, allMatched } = await runNavigationSequence(page, '#rsi-floor-addr', steps);
    assert.equal(allMatched, true);
    if (round >= WARMUP) floorSamples.push(total);
  }
  await page.evaluate(() => { try { localStorage.removeItem('__rsi_floor_nav'); } catch {} });
  await writeFile(
    join(report, 'result.json'),
    JSON.stringify(
      {
        product,
        browser: browser.version(),
        samples_ms: samples,
        floor_samples_ms: floorSamples,
        work_equivalent: equivalent,
      },
      null,
      2,
    ),
  );
} catch (error) {
  failure = error;
  throw error;
} finally {
  floorHostServer.closeAllConnections?.();
  floorHostServer.close();
  fixtureServer.closeAllConnections?.();
  fixtureServer.close();
  await finishFixture(failure, () => browser?.close(), () => shell?.close(), () => provider?.close(), () => service?.close());
}
