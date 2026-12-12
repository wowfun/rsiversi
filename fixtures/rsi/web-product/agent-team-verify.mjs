import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {liveTurnTerminal, requireProviderUsage} from './evidence.mjs';
import {liveFixture} from './live-fixture.mjs';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  connectWithLocalLaunch, registerWorkspace, isSessionSettled, launchBrowserOptions,
  readSessionHistory,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
const live = process.argv.includes('--live');
let service, browser, page, fixture;
const size = {width:1440,height:900};
const subject = 'Verify the release checklist';
const errors = [];
const metrics = {};
async function capture(name, region) {
  const geometry = await region.evaluate(el => {
    const r = el.getBoundingClientRect();
    return {inView:r.x >= -1 && r.y >= -1 && r.right <= innerWidth + 1 && r.bottom <= innerHeight + 1,
      overflow:el.scrollWidth - el.clientWidth, pageOverflow:document.documentElement.scrollWidth - innerWidth};
  });
  await page.screenshot({path:join(report, name + '.png')});
  assert.deepEqual(geometry, {inView:true, overflow:0, pageOverflow:0}, name + ' bounds');
  if (await region.evaluate(el => el instanceof HTMLDialogElement)) {
    const usable = await region.evaluate(el => {
      const title = el.querySelector('h2').getBoundingClientRect();
      const note = el.querySelector('p').getBoundingClientRect();
      return title.bottom <= note.top && el.querySelector('[value=cancel]') === document.activeElement &&
        Array.from(el.querySelectorAll('button')).every(button => {
          const bounds = button.getBoundingClientRect();
          return note.bottom <= bounds.top &&
            button.contains(document.elementFromPoint(bounds.x + bounds.width/2,bounds.y + bounds.height/2));
        });
    });
    assert(usable, name + ' ordered content, focused cancellation and reachable actions');
    geometry.usable = usable;
  }
  metrics[name] = geometry;
}
try {
  if (live) {
    fixture = await liveFixture({localWeb:true,foregroundHost:true});
    service = fixture.service;
  } else {
    await mkdir(report);
    service = await startService({binary:paired.binary,assets:paired.assets,report,localWeb:true,foregroundHost:true});
  }
  browser = await chromium.launch(launchBrowserOptions());
  page = await browser.newPage({locale:'en-US',viewport:size,reducedMotion:'reduce'});
  page.setDefaultTimeout(15_000);
  page.on('pageerror', error => errors.push(error.name));
  await connectWithLocalLaunch(page,service.launchUrl);
  const workspace = await registerWorkspace(page,service.workspace);
  const selector = page.locator('[data-action="model-options"]');
  const menu = page.locator('.rsi-model-menu:has(.rsi-team-mode)');
  const toggle = page.getByRole('switch',{name:'Enable agent teamwork'});
  const panel = page.locator('[data-session-panel]');
  const section = panel.locator('[data-panel-section="shared-tasks"]');
  const open = async () => {
    await selector.click();
    const summary = menu.locator('.rsi-team-mode summary:visible');
    await summary.focus();
    assert.equal(await summary.evaluate(el => el === document.activeElement),true);
    await page.keyboard.press('Enter');
    await waitUntil(() => toggle.isEnabled(), 'Team switch ready');
    assert.equal(await toggle.evaluate(el => el === document.activeElement),true);
  };
  const select = async () => {
    const group = page.locator(`[data-action="toggle-workspace"][data-workspace-id="${workspace.id}"]`);
    if (await group.getAttribute('aria-expanded') === 'false') await group.click();
    await page.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
  };
  await page.reload();
  await page.locator('[data-action="toggle-workspace"]').waitFor();
  await page.locator('[data-action="new-session"]').click();
  await open();
  assert.equal(await toggle.isChecked(),false);
  await toggle.press('Space');
  await waitUntil(() => toggle.isChecked(), 'enabled in saved projection');
  await capture('menu',menu);
  await page.keyboard.press('Escape');
  const prompt = live
    ? 'Call team_task_create once. Set subject exactly to "Verify the release checklist" and description to "Report the observed result." Leave this task pending. Do not call other tools. Reply TEAM_CREATED after success.'
    : 'Review the shared task board.';
  await page.locator('textarea[name="prompt"]').fill(prompt);
  await page.locator('[data-action="send-prompt"]').click();
  const conversation = page.locator('.rsi-session-item.is-active');
  await conversation.waitFor();
  const sessionId = await conversation.getAttribute('data-session-id');
  assert(sessionId);
  await waitUntil(() => isSessionSettled(page,sessionId),'team task creation',live ? 180_000 : 30_000);
  const facts = (await readSessionHistory(page,sessionId)).facts.map(f => ({seq:f.seq,...f.body ?? f}));
  assert.equal(liveTurnTerminal(facts,prompt,-1)?.outcome.status,'completed');
  const usage = live ? requireProviderUsage(facts) : [];
  const results = facts.filter(f => f.type === 'tool_result');
  assert.equal(results.length, live ? 1 : 14);
  assert(results.every(f => f.result?.is_error === false));
  assert.equal(results[0].result.value.subject,subject);
  if (live) assert.equal(service.provider.requests.length,0);
  await section.getByText(subject,{exact:true}).waitFor();
  const rows = section.locator('li');
  assert.equal(await rows.count(),live ? 1 : 5);
  if (!live) {
    assert.equal(await rows.first().getAttribute('data-status'),'in_progress');
    await section.getByRole('button',{name:'Show all 11'}).click();
    assert.equal(await rows.count(),11);
    assert.equal(await rows.last().getAttribute('data-status'),'completed');
    const show = page.locator('[data-context-meter]');
    await show.click();
    await show.click();
    assert.equal(await rows.count(),11);
    await section.getByRole('button',{name:'Show fewer'}).click();
  }
  await capture('board',panel);
  await service.restart();
  await connectWithLocalLaunch(page,service.launchUrl);
  await select();
  await section.getByText(subject,{exact:true}).waitFor();
  await page.setViewportSize({width:390,height:844});
  await page.emulateMedia({colorScheme:'dark'});
  await open();
  assert.equal(await toggle.isChecked(),true);
  await capture('mobile-menu',menu);
  await toggle.press('Space');
  const confirm = page.getByRole('dialog',{name:'Turn off agent teamwork?'});
  await confirm.waitFor();
  await capture('confirm',confirm);
  await page.keyboard.press('Escape');
  await confirm.waitFor({state:'hidden'});
  await waitUntil(() => selector.evaluate(el => el === document.activeElement),'return selector focus');
  await open();
  assert.equal(await toggle.isChecked(),true);
  await toggle.click();
  await confirm.getByRole('button',{name:'Turn off',exact:true}).click();
  await confirm.waitFor({state:'hidden'});
  await open();
  await waitUntil(async () => !await toggle.isChecked(),'disabled from saved projection');
  await toggle.press('Space');
  await waitUntil(() => toggle.isChecked(),'enabled again');
  await page.keyboard.press('Escape');
  await page.locator('[data-context-meter]').click();
  await section.getByText(subject,{exact:true}).waitFor();
  await capture('restored-mobile',panel);
  assert.deepEqual(errors,[]);
  await writeFile(join(report,'result.json'),JSON.stringify({
    live,platform:process.platform,usage,mockRequests:service.provider.requests.length,results:results.length,
    restored:true,confirmedDisable:true,cancelKeepsMode:true,keyboardFocus:true,metrics,
  },null,2));
} catch (error) {
  await page?.screenshot({path:join(report,'failed.png'),timeout:5000}).catch(()=>{});
  throw error;
} finally {
  try {await browser?.close();}
  finally {
    try {if(fixture) await fixture.close(); else await service?.close();}
    finally {await closePaired();}
  }
}
