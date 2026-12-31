import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { finishFixture } from '../web-product/cleanup.mjs';
import {
  launchBrowserOptions,
  protocols,
  rsiStream,
} from '../web-product/workbench-browser.mjs';
import { seedWorkbench } from './seeded-workbench.mjs';
import { referenceCall } from './schedule.mjs';

import { measureTransitions, transition } from './transition-floor.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
await mkdir(report, { recursive: true });
const cleanup = [];
let browser;
let page;
let failure;
try {
  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({ locale: 'en', viewport: { width: 1440, height: 900 } });
  page = await context.newPage();
  await seedWorkbench(page, cleanup, {
    product, home, reference, binary, assets, report, seed: 'Seed schedule CRUD conversation',
  });
  if (native) assert(await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id'));

  const action = name => page.locator('[data-action="' + name + '"]:visible').first();
  const section = page.locator('[data-testid="task-manager-page"]');
  const button = name => page.getByRole('button', { name, exact: true });
  const menuItem = name => page.getByRole('menuitem', { name, exact: true });
  const detail = native ? '#rsi-reminder-detail:has(#rsi-task-records-tab:enabled) #rsi-selected-reminder'
    : 'aside[aria-label="Task details"]';
  const catalog = async () => {
    if (native) {
      const [tasks] = await rsiStream(page, protocols.schedule, 'schedule', 'observe', 2, {}, 1);
      return tasks.map(({ reminder, target }) => ({
        id: reminder.id, title: reminder.title, prompt: reminder.prompt, target,
        once: reminder.recurrence.kind === 'once', due: reminder.due_ms,
      }));
    }
    const tasks = await referenceCall(page, 'schedule/catalog', {});
    return tasks.map(task => ({
      id: task.id, title: task.title, prompt: task.prompt, target: task.target.kind,
      once: task.kind === 'rrule' && /;COUNT=1(?:;|$)/.test(task.rrule), due: Date.parse(task.scheduledAt),
    }));
  };
  await (native ? action('open-schedules') : button('Automation tasks')).click();
  await measureTransitions(page, report, product, async round => {
    const prompt = `Schedule CRUD round ${round}`;
    let save;
    if (native) {
      await action('reminder-options').click();
      await action('manual-reminder').click();
      const editor = page.locator('aside .rsi-schedule-editor');
      await editor.locator('[name=title]').fill(prompt);
      await editor.locator('[name=task]').fill(prompt);
      save = action('save-reminder');
    } else {
      await section.getByRole('button', { name: 'Choose a creation method', exact: true }).click();
      await menuItem('Create manually').click();
      const editor = page.getByRole('complementary', { name: 'New automation task', exact: true });
      await editor.getByLabel('Name', { exact: true }).fill(prompt);
      await editor.getByLabel('Instruction', { exact: true }).fill(prompt);
      save = editor.getByRole('button', { name: 'Create', exact: true });
    }
    const text = native ? prompt : undefined;
    const create = await transition(page, save, detail, { text });
    const tasks = await catalog();
    assert.equal(tasks.length, 1);
    const [task] = tasks;
    assert(task.id && task.once && task.due > Date.now());
    assert.equal(task.title, prompt);
    assert.equal(task.prompt, prompt);
    assert.equal(task.target, 'new_once');
    await (native ? action('reminder-actions') : button('Automation task actions')).click();
    await (native ? action('delete-reminder') : menuItem('Delete task')).click();
    const confirm = native ? action('confirm-delete-reminder') : button('Confirm deletion');
    const remove = await transition(page, confirm, detail, { text, absent: true });
    const remaining = await catalog();
    assert.equal(remaining.length, 0, 'Deleting the only task must empty the catalog');
    return { components: { create, delete: remove }, verified: { target: task.target, once: task.once, remaining: remaining.length } };
  });
} catch (error) {
  failure = error;
  await page?.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
  throw error;
} finally {
  await finishFixture(failure, () => browser?.close(), ...cleanup);
}
