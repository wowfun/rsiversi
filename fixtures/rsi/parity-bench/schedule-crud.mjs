import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { finishFixture } from '../web-product/cleanup.mjs';
import { startService } from '../web-product/service.mjs';
import {
  connectWithLocalLaunch,
  fixtureDefaultWorkspace,
  launchBrowserOptions,
  protocols,
  rsiApi,
} from '../web-product/workbench-browser.mjs';
import { navigateShell, sendReferenceSeed } from './idle-workbench.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { referenceCall } from './schedule.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;

function armClickToState(page, checkFn, arg) {
  return page.evaluate(({ source, arg }) => {
    const predicate = new Function('arg', `return (${source})(arg);`);
    window.__scheduleSample = new Promise((resolve, reject) => {
      window.addEventListener('click', () => {
        const start = performance.now();
        let raf;
        const check = () => {
          if (!predicate(arg)) return;
          if (!raf) raf = requestAnimationFrame(() => {
            if (!predicate(arg)) { raf = undefined; return; }
            clearTimeout(timer);
            observer.disconnect();
            resolve(performance.now() - start);
          });
        };
        const observer = new MutationObserver(check);
        const timer = setTimeout(() => {
          observer.disconnect();
          cancelAnimationFrame(raf);
          reject(Error('schedule CRUD transition timed out'));
        }, 30_000);
        observer.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
        check();
      }, { capture: true, once: true });
    });
  }, { source: checkFn.toString(), arg });
}

await mkdir(report, { recursive: true });
let service;
let provider;
let shell;
let browser;
let failure;
try {
  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({ locale: 'en', viewport: { width: 1440, height: 900 } });
  const page = await context.newPage();
  let sourceSession;
  if (native) {
    service = await startService({ binary, assets, report, localWeb: true, defaultWorkspace: true });
    await connectWithLocalLaunch(page, service.launchUrl);
    await fixtureDefaultWorkspace(page, service.home);
    await page.locator('textarea[name="prompt"]').fill('Seed schedule CRUD conversation');
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });
    sourceSession = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
    assert(sourceSession);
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
    await sendReferenceSeed(editor, send, 'Seed schedule CRUD conversation');
    await page.getByRole('button', { name: 'Stop generating', exact: true }).waitFor({ state: 'hidden' });
  }

  const samples = [];
  let equivalent = true;
  for (let round = 0; round < ROUNDS; round++) {
    const prompt = `Schedule CRUD round ${round}`;
    if (native) {
      const action = name => page.locator(`[data-action="${name}"]:visible`).first();
      if (!(await page.locator('[data-action="reminder-options"]:visible').count())) {
        await action('open-schedules').click();
      }
      await action('reminder-options').click();
      await action('manual-reminder').click();
      const editor = page.locator('dialog.rsi-schedule-editor[open]');
      await editor.locator('textarea').fill(prompt);
      await editor.locator('[name=destination]').selectOption(sourceSession);
      await editor.locator('[name=frequency]').selectOption('interval');
      await editor.locator('[name=minutes]').fill('1440');
      await armClickToState(page, text => [...document.querySelectorAll('[data-action="select-reminder"]')]
        .some(el => el.textContent?.includes(text)), prompt);
      await action('save-reminder').click();
      const createMs = await page.evaluate(() => window.__scheduleSample);
      const row = page.locator('[data-action="select-reminder"]').filter({ hasText: prompt });
      await row.click();
      await action('delete-reminder').click();
      const confirm = page.locator('[data-action="confirm-delete-reminder"]:visible').first();
      await confirm.waitFor();
      await armClickToState(page, text => ![...document.querySelectorAll('[data-action="select-reminder"]')]
        .some(el => el.textContent?.includes(text)), prompt);
      await confirm.click();
      const deleteMs = await page.evaluate(() => window.__scheduleSample);
      const catalog = await rsiApi(page, protocols.session, 'session', 'scheduled-tasks', 5, 'read', null);
      const stillPresent = catalog.body.sessions.some(group => group.reminders.some(item => item.rule.prompt === prompt));
      const ok = catalog.status === 200 && !stillPresent;
      if (round >= WARMUP) {
        samples.push(createMs + deleteMs);
        equivalent &&= ok;
      }
      assert(ok, `native schedule round ${round} was not deleted cleanly`);
    } else {
      const pageSection = page.locator('[data-testid="task-manager-page"]');
      if (!(await pageSection.isVisible().catch(() => false))) {
        await page.getByRole('button', { name: 'Automation tasks', exact: true }).click();
        await pageSection.waitFor();
      }
      await pageSection.getByRole('button', { name: 'Choose a creation method', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Create manually', exact: true }).click();
      const createPanel = page.getByRole('complementary', { name: 'New automation task', exact: true });
      await createPanel.waitFor();
      await createPanel.getByLabel('Name', { exact: true }).fill(prompt);
      await createPanel.getByLabel('Instruction', { exact: true }).fill(prompt);
      await armClickToState(page, () => Boolean(document.querySelector('aside[aria-label="Task details"]')));
      await createPanel.getByRole('button', { name: 'Create', exact: true }).click();
      const createMs = await page.evaluate(() => window.__scheduleSample);
      const detailPanel = page.getByRole('complementary', { name: 'Task details', exact: true });
      await detailPanel.getByRole('button', { name: 'Automation task actions', exact: true }).click();
      await page.getByRole('menuitem', { name: 'Delete task', exact: true }).click();
      await armClickToState(page, () => !document.querySelector('aside[aria-label="Task details"]'));
      await page.getByRole('button', { name: 'Confirm deletion', exact: true }).click();
      const deleteMs = await page.evaluate(() => window.__scheduleSample);
      const catalog = await referenceCall(page, 'schedule/catalog', {});
      const stillPresent = (catalog?.tasks ?? catalog?.items ?? []).some(item => item.title === prompt || item.prompt === prompt);
      const ok = !stillPresent;
      if (round >= WARMUP) {
        samples.push(createMs + deleteMs);
        equivalent &&= ok;
      }
      assert(ok, `reference schedule round ${round} was not deleted cleanly`);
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
