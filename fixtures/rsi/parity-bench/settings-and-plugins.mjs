import assert from 'node:assert/strict';
import { mkdir, open as openFile, unlink, writeFile } from 'node:fs/promises';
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
      ? () => Boolean(document.querySelector('[data-action="add-provider"], [data-section="provider-editor"]'))
      : () => [...document.querySelectorAll('button')].some(b => b.textContent?.trim() === 'Add model provider'));
    await dialog.getByRole(native ? 'tab' : 'button', { name: 'Models', exact: true }).click();
    const modelsMs = await page.evaluate(() => window.__clickSample);
    await (native
      ? dialog.locator('[data-action="close-settings"]')
      : dialog.getByRole('button', { name: 'Close', exact: true })).click();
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
  const floorRoute = '**/__bench_floor_settings';
  await page.route(floorRoute, async route => {
    const tmp = join(home, 'floor-settings.tmp');
    const fh = await openFile(tmp, 'w');
    try {
      await fh.writeFile('timeout_ms = 45000\n');
      await fh.datasync();
    } finally {
      await fh.close();
      await unlink(tmp).catch(() => {});
    }
    await route.fulfill({ status: 200, contentType: 'application/json', body: '{"ok":true}' });
  });
  const floorSamples = [];
  try {
    await page.evaluate(() => {
      const btn = document.createElement('button');
      btn.id = 'rsi-floor-btn';
      btn.type = 'button';
      btn.style.cssText = 'position:fixed;left:0;top:0;width:8px;height:8px;opacity:0.01;z-index:2147483647';
      btn.addEventListener('click', () => {
        const step = Number(btn.dataset.step || '0') + 1;
        if (step % 2 === 1) {
          btn.dataset.step = String(step);
        } else {
          void fetch('/__bench_floor_settings', { method: 'POST', body: '{}' }).then(() => {
            btn.dataset.step = String(step);
          });
        }
      });
      document.body.append(btn);
    });
    for (let round = 0; round < ROUNDS; round++) {
      const s1 = String(round * 2 + 1);
      const s2 = String(round * 2 + 2);
      await page.evaluate(t => { window.__floorTarget = t; }, s1);
      await armClickToState(page, () => document.getElementById('rsi-floor-btn')?.dataset.step === window.__floorTarget);
      await page.locator('#rsi-floor-btn').click();
      const m1 = await page.evaluate(() => window.__clickSample);
      await page.evaluate(t => { window.__floorTarget = t; }, s2);
      await armClickToState(page, () => document.getElementById('rsi-floor-btn')?.dataset.step === window.__floorTarget);
      await page.locator('#rsi-floor-btn').click();
      const m2 = await page.evaluate(() => window.__clickSample);
      if (round >= WARMUP) floorSamples.push(m1 + m2);
    }
    await page.evaluate(() => document.getElementById('rsi-floor-btn')?.remove());
  } finally {
    await page.unroute(floorRoute).catch(() => {});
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
  await finishFixture(failure, () => browser?.close(), () => shell?.close(), () => service?.close());
}
