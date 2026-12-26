import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { link, mkdir, open as openFile, rm, unlink, writeFile } from 'node:fs/promises';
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

const SUB = 5;

await mkdir(report, { recursive: true });
const stagedFiles = [];
for (let round = 0; round < ROUNDS; round++) {
  const group = [];
  for (let sub = 0; sub < SUB; sub++) {
    const filename = `upload-${round}-${sub}.png`;
    const filePath = join(home, filename);
    await writeFile(filePath, png(128, 128, [(30 + round * 25 + sub * 7) & 255, (110 + sub * 19) & 255, 180, 255]));
    group.push({ filename, filePath });
  }
  stagedFiles.push(group);
}

function armUploadTimer(page, isNative, filename) {
  return page.evaluate(({ isNative, filename }) => {
    window.__uploadSample = new Promise((resolve, reject) => {
      const onChange = () => {
        const start = performance.now();
        let resolved = false;
        const settled = () => {
          if (isNative) {
            const card = document.querySelector('.rsi-file-card.rsi-chip[data-file-id]');
            return Boolean(card && !document.querySelector('.rsi-file-card progress') && card.getBoundingClientRect().width > 0);
          }
          const remove = [...document.querySelectorAll('button')].find(
            b => /remove/i.test(b.getAttribute('aria-label') ?? '') && (b.getAttribute('aria-label') ?? '').includes(filename),
          );
          if (!remove || remove.getBoundingClientRect().width <= 0) return false;
          const busy = document.querySelector('[aria-busy="true"], [role="progressbar"]');
          const send = [...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'Send message');
          return !busy && (!send || !send.disabled);
        };
        const check = () => {
          if (resolved || !settled()) return;
          resolved = true;
          clearTimeout(timer);
          observer.disconnect();
          resolve(performance.now() - start);
        };
        const observer = new MutationObserver(check);
        const timer = setTimeout(() => {
          observer.disconnect();
          reject(Error(`attachment upload timed out for ${filename}`));
        }, 30_000);
        observer.observe(document.body, { subtree: true, childList: true, attributes: true });
        check();
      };
      window.addEventListener('change', onChange, { capture: true, once: true });
    });
  }, { isNative, filename });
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
    await page.locator('textarea[name="prompt"]').fill('Seed attachment upload session');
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

  const samples = [];
  let equivalent = true;
  let floorStep = 0;
  for (let round = 0; round < ROUNDS; round++) {
    const subCount = native && round >= WARMUP ? SUB : 1;
    const subSamples = [];
    let roundOk = true;
    for (let sub = 0; sub < subCount; sub++) {
      const { filename, filePath } = stagedFiles[round][sub];
      if (native) {
        const chooser = await openComposerFileChooser(page);
        await armUploadTimer(page, true, filename);
        await chooser.setFiles(filePath);
        const elapsed = await page.evaluate(() => window.__uploadSample);
        const card = page.locator('.rsi-file-card.rsi-chip[data-file-id]').first();
        const removeBtn = card.locator('.rsi-chip-remove');
        const aria = await removeBtn.getAttribute('aria-label');
        const ok = Boolean(aria && aria.includes(filename));
        subSamples.push(elapsed);
        roundOk &&= ok;
        assert(ok, `native attachment missing ${filename}`);
        await removeBtn.click();
        await card.waitFor({ state: 'detached' });
      } else {
        const input = page.locator('input[type="file"]:not([disabled])').last();
        await armUploadTimer(page, false, filename);
        await input.setInputFiles(filePath);
        const elapsed = await page.evaluate(() => window.__uploadSample);
        const removeBtn = page.getByRole('button', { name: new RegExp(`Remove.*${filename}`, 'i') }).first();
        const ok = await removeBtn.isVisible();
        subSamples.push(elapsed);
        roundOk &&= ok;
        assert(ok, `reference attachment missing ${filename}`);
        await removeBtn.click();
        await removeBtn.waitFor({ state: 'detached' });
      }
    }
    if (round >= WARMUP) {
      subSamples.sort((a, b) => a - b);
      samples.push(subSamples[Math.floor(subSamples.length / 2)]);
      equivalent &&= roundOk;
    }
  }
  const floorCasRoot = join(home, 'floor-cas');
  await mkdir(floorCasRoot, { recursive: true });
  let floorSeq = 0;
  const floorServer = createServer(async (req, res) => {
    if (req.method === 'GET' && req.url === '/') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      res.end('<!doctype html><html lang="en"><head><meta charset="utf-8"></head><body></body></html>');
      return;
    }
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    const seq = ++floorSeq;
    const digestHex = createHash('sha256').update(body).update(String(seq)).digest('hex');
    const shardDir = join(floorCasRoot, digestHex.slice(0, 2));
    const digestDir = join(shardDir, digestHex);
    const tmp = join(floorCasRoot, `staging-${seq}.tmp`);
    const dest = join(digestDir, `upload-${seq}.png`);
    const fh = await openFile(tmp, 'w');
    try {
      await fh.writeFile(body);
      await fh.datasync();
    } finally {
      await fh.close();
    }
    await mkdir(digestDir, { recursive: true });
    await link(tmp, dest);
    for (const dirPath of [digestDir, shardDir]) {
      const dirFh = await openFile(dirPath, 'r');
      try {
        await dirFh.sync();
      } finally {
        await dirFh.close();
      }
    }
    await unlink(tmp).catch(() => {});
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end('{"ok":true}');
  });
  floorServer.on('connection', sock => sock.setNoDelay(true));
  floorServer.listen(0, '127.0.0.1');
  await once(floorServer, 'listening');
  const floorOrigin = `http://127.0.0.1:${floorServer.address().port}`;
  const floorSamples = [];
  try {
    await page.goto(`${floorOrigin}/`, { waitUntil: 'domcontentloaded' });
    await page.evaluate(() => {
      const input = document.createElement('input');
      input.type = 'file';
      input.id = 'rsi-floor-file-input';
      const chipHost = document.createElement('div');
      chipHost.id = 'rsi-floor-chip-host';
      input.addEventListener('change', async () => {
        const file = input.files?.[0];
        if (!file) return;
        await fetch('/__bench_floor_upload', { method: 'POST', body: file });
        const url = URL.createObjectURL(file);
        const chip = document.createElement('span');
        chip.id = 'rsi-floor-chip';
        const img = document.createElement('img');
        img.src = url;
        const rm = document.createElement('button');
        rm.type = 'button';
        rm.setAttribute('aria-label', `Remove ${file.name}`);
        rm.textContent = '×';
        chip.append(img, file.name, rm);
        chipHost.replaceChildren(chip);
        input.dataset.settled = String(Number(input.dataset.settled || '0') + 1);
      });
      document.body.append(input, chipHost);
    });
    for (let round = 0; round < ROUNDS; round++) {
      const subCount = round >= WARMUP ? SUB : 1;
      const subSamples = [];
      for (let sub = 0; sub < subCount; sub++) {
        const { filePath } = stagedFiles[round][sub];
        const expected = String(++floorStep);
        await page.evaluate(exp => {
          const inp = document.getElementById('rsi-floor-file-input');
          if (inp) inp.value = '';
          window.__floorUploadSample = new Promise((resolve, reject) => {
            window.addEventListener('change', () => {
              const start = performance.now();
              let resolved = false;
              const timer = setTimeout(() => {
                observer.disconnect();
                reject(Error(`floor upload timed out at round ${exp}`));
              }, 15_000);
              const check = () => {
                if (resolved) return;
                const chip = document.getElementById('rsi-floor-chip');
                if (document.getElementById('rsi-floor-file-input')?.dataset.settled !== exp) return;
                if (!chip || chip.getBoundingClientRect().width <= 0) return;
                resolved = true;
                clearTimeout(timer);
                observer.disconnect();
                resolve(performance.now() - start);
              };
              const observer = new MutationObserver(check);
              observer.observe(document.body, { subtree: true, childList: true, attributes: true });
              check();
            }, { capture: true, once: true });
          });
        }, expected);
        await page.locator('#rsi-floor-file-input').setInputFiles(filePath);
        subSamples.push(await page.evaluate(() => window.__floorUploadSample));
      }
      if (round >= WARMUP) {
        subSamples.sort((a, b) => a - b);
        floorSamples.push(subSamples[Math.floor(subSamples.length / 2)]);
      }
    }
  } finally {
    floorServer.closeAllConnections?.();
    floorServer.close();
    await rm(floorCasRoot, { recursive: true, force: true }).catch(() => {});
  }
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
  await finishFixture(failure, () => browser?.close(), () => shell?.close(), () => provider?.close(), () => service?.close());
}
