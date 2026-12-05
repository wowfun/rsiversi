import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import { chooseConversationAction, connectWithDeviceReceipt, launchBrowserOptions, registerWorkspace, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a new report directory');
await mkdir(report, {recursive:true});
let service, browser, page;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report});
  browser = await chromium.launch(launchBrowserOptions());
  page = await browser.newPage({ignoreHTTPSErrors:true, locale:'en', viewport:{width:1440,height:900}});
  await connectWithDeviceReceipt(page, service.origin, service.register('background job verification'));
  await registerWorkspace(page, service.workspace);
  await page.reload();
  await waitForWorkbench(page);
  await page.locator('textarea[name="prompt"]').fill('Please observe background job.');
  await page.locator('[data-action="send-prompt"]').click();
  await chooseConversationAction(page, '[data-dock-tab="tasks"]');
  const jobs = page.getByRole('region', {name:'Background jobs'});
  await jobs.getByText('Running', {exact:true}).waitFor();
  await jobs.getByRole('button', {name:/job-ready/}).click();
  await jobs.locator('pre').filter({hasText:'job-ready'}).waitFor();
  await page.screenshot({path:join(report,'running.png')});
  await writeFile(join(service.workspace,'job-release'), 'release\n');
  const summary = jobs.locator('summary');
  await summary.filter({hasText:'Finished (1)'}).waitFor();
  if (!await jobs.locator('details').evaluate(el => el.open)) await summary.click();
  await jobs.getByText('Completed', {exact:true}).waitFor();
  const finishedJob = jobs.getByRole('button', {name:/job-ready/});
  if (await finishedJob.getAttribute('aria-expanded') !== 'true') await finishedJob.click();
  await jobs.locator('pre').filter({hasText:'job-done'}).waitFor();
  await page.screenshot({path:join(report,'completed.png')});
  await writeFile(join(report,'result.json'), JSON.stringify({
    browser:browser.version(), platform:process.platform, provider_requests:service.provider.requests.length,
    running:true, completed:true, running_output:'job-ready', retained_output:'job-done',
  },null,2));
} catch (error) {
  if (page) {
    await page.screenshot({path:join(report,'failure.png')}).catch(() => {});
    await writeFile(join(report,'failure.txt'),await page.locator('body').innerText().catch(() => String(error)));
  }
  throw error;
} finally {
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
