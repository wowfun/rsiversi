import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {reviewedToolReply,startService} from './service.mjs';
import {connectWithDeviceReceipt, connectWithLocalLaunch, launchWorkbenchBrowser, writeBrowserResult, protocols, fixtureDefaultWorkspace, rsiApi} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
const owner = process.argv.includes('--stop');
assert(report, 'Set RSI_WEB_REPORT to a new report directory');
await mkdir(report, {recursive:true});
let service, browser, page;
try {
  service = await startService({defaultWorkspace:true, binary:paired.binary, assets:paired.assets, report, localWeb:owner});
  browser = await launchWorkbenchBrowser();
  page = await browser.newPage({ignoreHTTPSErrors:true, locale:'en', hasTouch:owner, viewport:{width:1440,height:900}});
  if (owner) await connectWithLocalLaunch(page, service.launchUrl);
  else await connectWithDeviceReceipt(page, service.origin, service.register('background job verification'));
  await fixtureDefaultWorkspace(page, service.home);
  const foreground = process.argv.includes('--foreground');
  if (foreground) {
    await page.locator('[data-composer-input]').fill('Observe the active command.');
    await page.locator('[data-action="send-prompt"]').click();
    const running = page.locator('.rsi-tool-result[data-phase="running"]');
    const step = page.locator('[data-action="toggle-step-fold"][aria-expanded="false"]');
    await running.or(step).first().waitFor();
    if (!await running.isVisible()) await step.click();
    const header = running.locator(':scope > summary');
    await header.getByText('Check the build').waitFor();
    await header.press('Enter');
    const tail = running.locator('[data-terminal-output]');
    await tail.getByText('phase-one').waitFor();
    await page.screenshot({path:join(report,'foreground-live.png')});
    await header.press('Space');
    await tail.waitFor({state:'detached'});
    await header.press('Enter');
    await tail.getByText('phase-one').waitFor();
    await writeFile(join(service.workspace,'next-phase'),'release\n');
    const settled = page.locator('.rsi-tool-result[data-phase="settled"]').filter({hasText:'Check the build'});
    await page.getByText(reviewedToolReply).first().waitFor();
    const turn = page.locator('[data-action="toggle-turn-fold"][aria-expanded="false"]');
    if (await turn.isVisible()) await turn.click();
    if (await step.isVisible()) await step.click();
    if (!await settled.evaluate(row=>row.open)) await settled.locator(':scope > summary').press('Enter');
    await settled.locator('[data-terminal-output]').filter({hasText:'phase-two'}).waitFor();
    assert.equal(await settled.locator('.rsi-exit-code').count(),0);
    await page.screenshot({path:join(report,'foreground-settled.png')});
  }
  await page.locator('[data-composer-input]').fill('Please observe background job.');
  await page.locator('[data-action="send-prompt"]').click();
  const badge = page.getByRole('button', {name:'Jobs (1)', exact:true});
  await badge.focus();
  await badge.press('Enter');
  const jobs = page.getByRole('region', {name:'Background jobs'});
  await jobs.getByText('Running', {exact:true}).waitFor();
  assert(await jobs.evaluate(el => el === document.activeElement));
  const session = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
  const permission = await rsiApi(page, protocols.session, 'session', 'is-host-owner', 1, 'read', {target:session, input:null});
  assert.equal(permission.status, 200);
  assert.equal(permission.body.body, owner);
  const heading = jobs.locator('button.rsi-job-heading').filter({hasText:'job-ready'});
  await heading.click();
  await jobs.locator('pre').filter({hasText:'job-ready'}).waitFor();
  await page.screenshot({path:join(report,'running.png')});
  const stop = jobs.getByRole('button', {name:/^Stop /});
  const sizes = [];
  const checkTouch = async control => {
    const {width,height} = await control.boundingBox();
    sizes.push([width,height]);
    assert(width >= 44 && height >= 44, `${control} touch target ${width} x ${height}`);
  };
  if (owner) {
    await page.setViewportSize({width:390,height:844});
    await jobs.locator('pre').filter({hasText:'job-ready'}).waitFor();
    const copy = jobs.locator('.rsi-terminal-copy');
    await checkTouch(copy);
    assert(await copy.evaluate(button => {
      const {x,y,width,height} = button.getBoundingClientRect();
      return [[-21,0],[21,0],[0,-21],[0,21]].every(([dx,dy]) =>
        document.elementFromPoint(x + width/2 + dx,y + height/2 + dy) === button);
    }));
    await page.locator('[data-action="close-inspector"]').tap();
    await jobs.waitFor({state:'hidden'});
    await checkTouch(badge);
    await badge.tap();
    await jobs.getByText('Running', {exact:true}).waitFor();
    await checkTouch(heading);
    await checkTouch(stop);
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await stop.focus();
    await page.screenshot({path:join(report,'stop-compact.png')});
    await stop.press('Enter');
    assert(await stop.evaluate(button => button.hasAttribute('data-armed') && !button.disabled));
    assert(await badge.isVisible());
    await stop.press('Enter');
  } else {
    assert.equal(await stop.count(), 0);
    await writeFile(join(service.workspace,'job-release'), 'release\n');
  }
  await badge.waitFor({state:'hidden'});
  const summary = jobs.locator('summary');
  await summary.filter({hasText:'Finished (1)'}).waitFor();
  if (owner) await checkTouch(summary);
  if (!await jobs.locator('details').evaluate(el => el.open)) await summary.click();
  const outcome = owner ? 'Cancelled' : 'Completed';
  await jobs.getByText(outcome, {exact:true}).waitFor();
  if (await heading.getAttribute('aria-expanded') !== 'true') await heading.click();
  const retained = owner ? 'job-ready' : 'job-done';
  await jobs.locator('pre').filter({hasText:retained}).waitFor();
  await page.screenshot({path:join(report,owner ? 'cancelled.png' : 'completed.png')});
  await writeBrowserResult(join(report,'result.json'), browser, {
    platform:process.platform, provider_requests:service.provider.requests.length,
    host_owner:owner, foreground, running:true, outcome, header_cleared:true,
    running_output:'job-ready', retained_output:retained, touch_targets:sizes, binary_sha256:await paired.sha256(),
  });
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
