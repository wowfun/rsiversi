import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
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
const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;

await mkdir(report, { recursive: true });
const stagedFiles = [];
for (let round = 0; round < ROUNDS; round++) {
  const filename = `upload-${round}.png`;
  const filePath = join(home, filename);
  await writeFile(filePath, png(128, 128, [30 + round * 25, 110, 180, 255]));
  stagedFiles.push({ filename, filePath });
}

function armUploadTimer(page, isNative, filename) {
  return page.evaluate(({ isNative, filename }) => {
    window.__uploadSample = new Promise((resolve, reject) => {
      const onChange = () => {
        const start = performance.now();
        let raf;
        const settled = () => {
          if (isNative) {
            return Boolean(document.querySelector('.rsi-file-card.rsi-chip[data-file-id]'))
              && !document.querySelector('.rsi-file-card progress');
          }
          const remove = [...document.querySelectorAll('button')].find(
            b => /remove/i.test(b.getAttribute('aria-label') ?? '') && (b.getAttribute('aria-label') ?? '').includes(filename),
          );
          if (!remove) return false;
          const busy = document.querySelector('[aria-busy="true"], [role="progressbar"]');
          const send = [...document.querySelectorAll('button')].find(b => b.getAttribute('aria-label') === 'Send message');
          return !busy && (!send || !send.disabled);
        };
        const check = () => {
          if (!settled()) return;
          if (!raf) raf = requestAnimationFrame(() => {
            if (!settled()) { raf = undefined; return; }
            clearTimeout(timer);
            observer.disconnect();
            resolve(performance.now() - start);
          });
        };
        const observer = new MutationObserver(check);
        const timer = setTimeout(() => {
          observer.disconnect();
          cancelAnimationFrame(raf);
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
  for (let round = 0; round < ROUNDS; round++) {
    const { filename, filePath } = stagedFiles[round];
    if (native) {
      const chooser = await openComposerFileChooser(page);
      await armUploadTimer(page, true, filename);
      await chooser.setFiles(filePath);
      const elapsed = await page.evaluate(() => window.__uploadSample);
      const card = page.locator('.rsi-file-card.rsi-chip[data-file-id]').first();
      const removeBtn = card.locator('.rsi-chip-remove');
      const aria = await removeBtn.getAttribute('aria-label');
      const ok = Boolean(aria && aria.includes(filename));
      if (round >= WARMUP) {
        samples.push(elapsed);
        equivalent &&= ok;
      }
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
      if (round >= WARMUP) {
        samples.push(elapsed);
        equivalent &&= ok;
      }
      assert(ok, `reference attachment missing ${filename}`);
      await removeBtn.click();
      await removeBtn.waitFor({ state: 'detached' });
    }
  }
  await writeFile(
    join(report, 'result.json'),
    JSON.stringify({ product, browser: browser.version(), samples_ms: samples, work_equivalent: equivalent }, null, 2),
  );
} catch (error) {
  failure = error;
  throw error;
} finally {
  await finishFixture(failure, () => browser?.close(), () => shell?.close(), () => provider?.close(), () => service?.close());
}
