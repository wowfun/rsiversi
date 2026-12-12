import assert from 'node:assert/strict';
import { access, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { cleanupAll } from './cleanup.mjs';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { recordTaskFailure } from './task-checks.mjs';
import { chooseConversationAction, connectWithLocalLaunch, createWorkspaceSession,
  isSessionSettled, launchBrowserOptions, submitSessionPrompt, waitForWorkbench } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
await mkdir(report);
let service, browser, page;
try {
  service = await startService({ binary: paired.binary, assets: paired.assets, report, localWeb: true, foregroundHost: true });
  const folder = 'Documents';
  const filename = '笔记 1.txt';
  const original = folder + '/' + filename;
  const renamed = folder + '/Notes 2.txt';
  const created = folder + '/New notes.txt';
  await mkdir(join(service.workspace, folder));
  await writeFile(join(service.workspace, original), 'Recorded notes.');
  browser = await chromium.launch(launchBrowserOptions());
  page = await browser.newPage({ locale: 'en-US', viewport: {width: 1440, height: 900} });
  page.setDefaultTimeout(20_000);
  await connectWithLocalLaunch(page, service.launchUrl);
  const { sessionId, workspace } = await createWorkspaceSession(page, service.workspace);
  await submitSessionPrompt(page, sessionId, 'Inspect the local notes.');
  await waitUntil(() => isSessionSettled(page, sessionId), 'published session');
  await page.reload();
  await waitForWorkbench(page);
  const group = page.locator('[data-action="toggle-workspace"][data-workspace-id="' + workspace.id + '"]');
  if (await group.getAttribute('aria-expanded') === 'false') await group.click();
  await page.locator('.rsi-session-item[data-session-id="' + sessionId + '"]').click();
  await chooseConversationAction(page, '[data-dock-tab="files"]');
  const nav = page.locator('#rsi-file-navigator');
  const toolbar = [];
  for (const name of ['New file', 'New folder']) {
    const action = nav.getByRole('button', {name, exact:true});
    await action.waitFor();
    const {width, height, y} = await action.boundingBox();
    assert(width >= 24 && height >= 24);
    toolbar.push({name, width, height, y});
  }
  assert.equal(toolbar[1].height, toolbar[0].height, 'folder creation must fit a single line');
  assert.equal(toolbar[1].y, toolbar[0].y);
  async function menu(name, action) {
    const directory = nav.locator('details').filter({has: page.getByText(folder, {exact:true})}).first();
    if (name !== folder && !await directory.evaluate(el => el.open)) await directory.locator('summary').first().click();
    await nav.locator('[data-file-menu-name="' + name + '"]').click();
    await page.locator('[data-file-action="' + action + '"]').click();
  }
  const form = nav.locator('form');
  await menu(filename, 'rename');
  assert.equal(await form.getByRole('textbox').inputValue(), original);
  await form.getByRole('textbox').fill(renamed);
  await form.getByRole('textbox').press('Enter');
  await waitUntil(() => readFile(join(service.workspace, renamed), 'utf8').then(text => text === 'Recorded notes.', () => false), 'renamed file on disk');
  await assert.rejects(access(join(service.workspace, original)), {code:'ENOENT'});
  await nav.getByRole('button', {name:'Notes 2.txt', exact:true}).click();
  const viewer = page.frameLocator('.rsi-file-viewer iframe');
  await viewer.getByText('Recorded notes.', {exact:true}).waitFor();
  await writeFile(join(service.workspace, renamed), 'Updated notes.');
  await viewer.getByText('Updated notes.', {exact:true}).waitFor();
  await page.getByRole('button', {name:'Close file preview', exact:true}).click();
  await menu(folder, 'new-file');
  assert.equal(await form.getByRole('textbox').inputValue(), folder + '/');
  await form.getByRole('textbox').fill(created);
  await form.getByRole('textbox').press('Enter');
  await waitUntil(() => access(join(service.workspace, created)).then(() => true, () => false), 'created nested file');
  await menu('New notes.txt', 'delete');
  const confirm = form.locator('[data-confirm-delete]');
  assert.equal(await confirm.getAttribute('data-confirm-delete'), created);
  await page.screenshot({path: join(report,'nested-file-action.png')});
  await confirm.click();
  await waitUntil(() => access(join(service.workspace, created)).then(() => false, err => err.code === 'ENOENT'), 'removed created file');
  assert.equal(await readFile(join(service.workspace, renamed), 'utf8'), 'Updated notes.');
  await writeFile(join(report, 'result.json'), JSON.stringify({ok:true, browser:browser.version(), toolbar, original, renamed, created, watchedPreview:true, sha256:await paired.sha256()}, null, 2));
} catch (error) {
  if (page) await recordTaskFailure(page, report, {error:String(error), errors:[]});
  throw error;
} finally {
  await cleanupAll(() => browser?.close(), () => service?.close(), closePaired);
}
