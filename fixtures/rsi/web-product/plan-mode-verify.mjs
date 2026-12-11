import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithLocalLaunch, launchBrowserOptions, registerWorkspace, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a report directory');
await mkdir(report, {recursive:true});
let service, browser;
let stage = 'launch';
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, localWeb:true});
  browser = await chromium.launch(launchBrowserOptions());
  const page = await browser.newPage({locale:'en', viewport:{width:1440,height:900}});
  await connectWithLocalLaunch(page, service.launchUrl);
  const workspace = await registerWorkspace(page, service.workspace);
  await page.reload();
  await waitForWorkbench(page);
  await page.getByRole('combobox', {name:'Choose workspace',exact:true}).selectOption(workspace.id);
  await page.locator('button[data-action="new-session"]').click();
  await page.locator('[data-action="conversation-actions"]').waitFor();
  const prompt = page.locator('textarea[name="prompt"]');
  const leave = page.getByRole('button', {name:'Leave plan mode'});
  async function enter() {
    await prompt.fill('/plan');
    await page.getByRole('option', {name:/\/plan\b/}).click();
    await page.locator('[data-command-pill="plan"]').waitFor();
    await page.locator('[data-action="send-prompt"]').click();
    await leave.waitFor();
  }
  stage = 'draft plan entry';
  await enter();
  stage = 'draft plan exit';
  await leave.click();
  await leave.waitFor({state:'hidden'});
  assert.equal(service.provider.requests.length, 0);
  stage = 'draft promotion';
  await enter();
  await prompt.fill('Show a Markdown example');
  await prompt.press('Enter');
  await page.locator('.rsi-entry-assistant .rsi-entry-body').first().waitFor();
  const active = page.locator('.rsi-session-item.is-active');
  const id = await active.getAttribute('data-session-id');
  assert(id);
  stage = 'published session reload';
  await page.reload();
  await waitForWorkbench(page);
  await page.locator(`.rsi-session-item[data-session-id="${id}"]`).click();
  await leave.waitFor();
  await page.setViewportSize({width:390,height:844});
  await leave.focus();
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({path:join(report,'published-compact.png')});
  stage = 'published plan exit';
  await leave.press('Enter');
  await leave.waitFor({state:'hidden'});
  assert(await prompt.evaluate(el => el === document.activeElement));
  assert.equal(service.provider.requests.length, 1);
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform,draft_enter_exit:true,
    draft_model_requests:0,published_after_reload:true,compact_keyboard_exit:true,
    model_requests:service.provider.requests.length},null,2)+'\n');
} catch (error) {
  console.error('Failed during '+stage);
  throw error;
} finally {
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
