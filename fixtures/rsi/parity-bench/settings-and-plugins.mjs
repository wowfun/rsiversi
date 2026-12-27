import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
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

import { measureTransitions, transition } from './transition-floor.mjs';
import { referenceCall } from './schedule.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
await mkdir(report, { recursive: true });
let service;
let shell;
let browser;
let page;
let failure;
try {
  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({ locale: 'en', viewport: { width: 1440, height: 900 } });
  page = await context.newPage();
  if (native) {
    service = await startService({ binary, assets, report, localWeb: true, defaultWorkspace: true });
    await connectWithLocalLaunch(page, service.launchUrl);
  } else {
    await configureReferenceWorkspace(home, { disableTitleLlm: true });
    shell = launchShell({ product, home, reference });
    await openIdleWorkbench(page, await shell.ticket, false, true);
  }

  const panel = page.locator('[data-plugin-panel]');
  const shellItem = native ? panel.locator('#rsi-plugins-installed [data-settings-page="shell"]')
    : panel.getByRole('button', { name: 'Shell', exact: true });
  const detail = panel.locator(native ? '[role=tabpanel]:visible .rsi-plugin-detail' : '[data-plugin-item-detail="shell"]');
  const timeout = detail.locator(native ? '[name="timeout_ms"]' : '#plugin-config-shell-timeout');
  await measureTransitions(page, report, product, async round => {
    const dialog = await openSettings(page, native, 'en');
    const tab = dialog.getByRole(native ? 'tab' : 'button', { name: 'Models', exact: true });
    const models = native
      ? await transition(page, tab, '[data-action="add-provider"], [data-section="provider-editor"]')
      : await transition(page, tab, '[role="dialog"] button', { text: 'Add model provider' });
    await dialog.getByRole('button', { name: 'Close', exact: true }).click();
    await dialog.waitFor({ state: 'hidden' });

    await (native ? page.locator('[data-action="open-plugins"]')
      : page.getByRole('button', { name: 'Plugins', exact: true })).click();
    await shellItem.click();
    const expected = 45_000 + round * 1_000;
    await timeout.fill(String(expected));
    const submit = detail.getByRole('button', { name: 'Save', exact: true });
    const save = native
      ? await transition(page, submit, '.rsi-plugin-detail [role="status"]', { text: 'Changes saved.' })
      : await transition(page, submit, '[data-plugin-item-detail="shell"] button:disabled', { text: 'Save' });
    let stored;
    if (native) {
      const reply = await rsiApi(page, protocols.settings, 'settings', 'read', 1, 'read', { namespace: 'rsi.shell' });
      assert.equal(reply.status, 200);
      stored = reply.body.value.timeout_ms;
      await detail.getByRole('button', { name: 'Back to plugins', exact: true }).click();
      await page.locator('[data-action="close-plugins"]').click();
    } else {
      const { namespaces } = await referenceCall(page, 'settings/describe', {});
      const entry = namespaces.find(({ ns }) => ns === 'bash-sandbox' || ns === 'pwsh-sandbox');
      stored = entry.user.timeoutMs;
      await page.getByRole('button', { name: /^new session$/i }).first().click();
    }
    assert.equal(stored, expected, 'Saved timeout must match the Host settings');
    return { components: { models, save }, verified: { timeout_ms: stored } };
  });
} catch (error) {
  failure = error;
  await page?.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
  throw error;
} finally {
  await finishFixture(failure, () => browser?.close(), () => shell?.close(), () => service?.close());
}
