import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { finishFixture } from '../web-product/cleanup.mjs';
import { startService } from '../web-product/service.mjs';
import {
  connectWithLocalLaunch,
  launchBrowserOptions,
  protocols,
  rsiApi,
} from '../web-product/workbench-browser.mjs';
import { openIdleWorkbench } from './idle-workbench.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';
import { openSettings } from './workbench-settings.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;

function armClickToState(page, checkFn) {
  return page.evaluate(source => {
    const predicate = new Function(`return (${source})();`);
    window.__clickSample = new Promise((resolve, reject) => {
      window.addEventListener('click', () => {
        const start = performance.now();
        let raf;
        const check = () => {
          if (!predicate()) return;
          if (!raf) raf = requestAnimationFrame(() => {
            if (!predicate()) { raf = undefined; return; }
            clearTimeout(timer);
            observer.disconnect();
            resolve(performance.now() - start);
          });
        };
        const observer = new MutationObserver(check);
        const timer = setTimeout(() => {
          observer.disconnect();
          cancelAnimationFrame(raf);
          reject(Error('click-to-state transition timed out'));
        }, 30_000);
        observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
        check();
      }, { capture: true, once: true });
    });
  }, checkFn.toString());
}

await mkdir(report, { recursive: true });
let service;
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
  } else {
    await configureReferenceWorkspace(home, { disableTitleLlm: true });
    shell = launchShell({ product, home, reference });
    await openIdleWorkbench(page, await shell.ticket, false, true);
  }

  const samples = [];
  let equivalent = true;
  for (let round = 0; round < ROUNDS; round++) {
    const timeoutMs = 45_000 + round * 1_000;
    const dialog = await openSettings(page, native, 'en');
    await armClickToState(page, native
      ? () => Boolean(document.querySelector('[data-action="add-provider"]'))
      : () => [...document.querySelectorAll('button')].some(b => b.textContent?.trim() === 'Add model provider'));
    await dialog.getByRole(native ? 'tab' : 'button', { name: 'Models', exact: true }).click();
    const modelsMs = await page.evaluate(() => window.__clickSample);
    await dialog.getByRole('button', { name: 'Close', exact: true }).click();
    await dialog.waitFor({ state: 'hidden' });

    if (native) {
      await page.locator('[data-action="open-plugins"]').click();
      await page.locator('#rsi-plugins-installed [data-settings-page="shell"]').click();
      const detail = page.locator('[role=tabpanel]:visible .rsi-plugin-detail');
      const timeoutInput = detail.locator('[name="timeout_ms"]');
      await timeoutInput.waitFor();
      await timeoutInput.fill(String(timeoutMs));
      await armClickToState(page, () => {
        const panel = document.querySelector('[role="tabpanel"]:not([hidden]) .rsi-plugin-detail');
        return Boolean(panel && panel.textContent?.includes('Changes saved.'));
      });
      await detail.locator('button[type="submit"]').click();
      const saveMs = await page.evaluate(() => window.__clickSample);
      const persisted = await rsiApi(page, protocols.settings, 'settings', 'read', 1, 'read', { namespace: 'rsi.shell' });
      const ok = persisted.status === 200 && persisted.body.value.timeout_ms === timeoutMs;
      if (round >= WARMUP) {
        samples.push(modelsMs + saveMs);
        equivalent &&= ok;
      }
      assert(ok, `native shell timeout ${timeoutMs} did not persist`);
      await detail.getByRole('button', { name: 'Back to Installed', exact: true }).click();
      await page.locator('[data-action="close-plugins"]').click();
    } else {
      await page.getByRole('button', { name: 'Plugins', exact: true }).click();
      const panel = page.locator('[data-plugin-panel]');
      await panel.getByRole('button', { name: 'Shell', exact: true }).click();
      const timeoutInput = panel.locator('#plugin-config-shell-timeout');
      await timeoutInput.waitFor();
      await timeoutInput.fill(String(timeoutMs));
      await armClickToState(page, () => {
        const btn = [...document.querySelectorAll('[data-plugin-panel] button')].find(b => b.textContent?.trim() === 'Save');
        return Boolean(btn && btn.disabled);
      });
      await panel.getByRole('button', { name: 'Save', exact: true }).click();
      const saveMs = await page.evaluate(() => window.__clickSample);
      const ok = Number(await timeoutInput.inputValue()) === timeoutMs;
      if (round >= WARMUP) {
        samples.push(modelsMs + saveMs);
        equivalent &&= ok;
      }
      assert(ok, `reference shell timeout ${timeoutMs} did not persist`);
      await page.getByRole('button', { name: /^new session$/i }).first().click();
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
  await finishFixture(failure, () => browser?.close(), () => shell?.close(), () => service?.close());
}
