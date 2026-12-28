import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { finishFixture } from '../web-product/cleanup.mjs';
import { png } from '../web-product/png.mjs';
import { startService } from '../web-product/service.mjs';
import {
  connectWithLocalLaunch,
  fixtureDefaultWorkspace,
  launchBrowserOptions,
  openComposerFileChooser,
} from '../web-product/workbench-browser.mjs';
import { navigateShell, sendReferenceSeed } from './idle-workbench.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
const WARMUP = 4;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;

const receiver = createServer(async (request, response) => {
  if (request.method === 'POST') {
    let bytes = 0;
    for await (const chunk of request) bytes += chunk.length;
    response.end(String(bytes));
  } else {
    response.writeHead(200, {'content-type':'text/html'});
    response.end('<!doctype html><input type="file"><div></div><button disabled>Send</button>');
  }
});

async function prepareBlank(page) {
  await page.goto('http://127.0.0.1:' + receiver.address().port + '/');
  await page.evaluate(() => {
    const input = document.querySelector('input');
    const chip = document.querySelector('div');
    const send = document.querySelector('button');
    input.onchange = async () => {
      const file = input.files[0];
      const response = await fetch('/', {method:'POST', body:file});
      if (Number(await response.text()) !== file.size) throw Error('Incomplete loopback upload');
      const preview = new Image(32, 32);
      preview.src = URL.createObjectURL(file);
      const remove = document.createElement('button');
      remove.ariaLabel = 'Remove ' + file.name;
      remove.textContent = '×';
      remove.onclick = () => {
        URL.revokeObjectURL(preview.src);
        chip.replaceChildren();
        send.disabled = true;
      };
      chip.append(preview, file.name, remove);
      send.disabled = false;
    };
  });
}

async function sample(page, filePath, filename, blank = false) {
  const chooser = !blank && native ? await openComposerFileChooser(page) : null;
  const remove = (blank || !native ? '' : '.rsi-file-card.rsi-chip[data-file-id] ') +
    'button[aria-label^="Remove "][aria-label$=" ' + filename + '"]';
  const send = blank ? 'body > button' : native ? '[data-action="send-prompt"]' : 'button[aria-label="Send message"]';
  await page.evaluate(({remove, send}) => {
    window.uploadSample = new Promise((resolve, reject) => {
      window.addEventListener('change', event => {
        const start = performance.now();
        const file = event.target.files[0].name;
        const observer = new MutationObserver(() => {
          const button = document.querySelector(remove);
          if (!button || !document.querySelector(send + ':enabled') || !button.getBoundingClientRect().width) return;
          clearTimeout(timer);
          observer.disconnect();
          resolve({elapsed:performance.now() - start, file});
        });
        const timer = setTimeout(() => {
          observer.disconnect();
          reject(Error('Attachment did not settle for ' + file));
        }, 30_000);
        observer.observe(document.body, {subtree:true, childList:true, attributes:true});
      }, {capture:true, once:true});
    });
  }, {remove, send});
  if (chooser) await chooser.setFiles(filePath);
  else await page.locator('input[type="file"]:enabled').last().setInputFiles(filePath);
  const result = await page.evaluate(() => window.uploadSample);
  assert.equal(result.file, filename);
  const button = page.locator(remove);
  await button.click();
  await button.waitFor({state:'detached'});
  return result;
}

await mkdir(report, {recursive:true});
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
    await page.locator('[data-composer-input]').fill('Seed attachment upload session');
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });
  } else {
    await configureReferenceWorkspace(home, { disableTitleLlm: true });
    provider = await messagesProvider();
    shell = launchShell({
      product, home, reference,
      environment: { DEEPSEEK_API_KEY: 'isolated-fixture-secret', DEEPSEEK_BASE_URL: provider.origin },
    });
    await navigateShell(page, await shell.ticket);
    const consent = page.getByRole('button', { name: 'Continue', exact: true });
    await page.addLocatorHandler(consent, button => button.click(), { times: 1 });
    const editor = page.locator('[data-composer-input][contenteditable="true"]');
    await editor.waitFor();
    const send = page.getByRole('button', { name: 'Send message', exact: true });
    await sendReferenceSeed(editor, send, 'Seed attachment upload session');
    await page.getByRole('button', { name: 'Stop generating', exact: true }).waitFor({ state: 'hidden' });
  }

  receiver.listen(0, '127.0.0.1');
  await once(receiver, 'listening');
  const blank = await context.newPage();
  await prepareBlank(blank);
  const checks = [];
  const samples = [];
  const floorSamples = [];
  for (let round = 0; round < ROUNDS; round++) {
    const filename = `upload-${round}.png`;
    const filePath = join(home, filename);
    await writeFile(filePath, png(128, 128, [30 + round * 25, 110, 180, 255]));
    await page.bringToFront();
    const result = await sample(page, filePath, filename);
    await blank.bringToFront();
    const floor = await sample(blank, filePath, filename, true);
    if (round >= WARMUP) {
      samples.push(result.elapsed);
      floorSamples.push(floor.elapsed);
      checks.push(result.file);
    }
  }
  await writeFile(
    join(report, 'result.json'),
    JSON.stringify(
      {
        product,
        browser: browser.version(),
        samples_ms: samples,
        floor_samples_ms: floorSamples,
        checks,
      },
      null,
      2,
    ),
  );
} catch (error) {
  failure = error;
  throw error;
} finally {
  await finishFixture(failure, () => receiver.close(), () => browser?.close(), () => shell?.close(), () => provider?.close(), () => service?.close());
}
