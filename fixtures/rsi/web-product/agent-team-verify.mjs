import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {liveTurnTerminal, requireProviderUsage} from './evidence.mjs';
import {liveFixture} from './live-fixture.mjs';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  openWorkspaceSession,
  emulateTheme,
  connectWithLocalLaunch, fixtureDefaultWorkspace, isSessionSettled, launchWorkbenchBrowser, writeBrowserResult,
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
  browser = await launchWorkbenchBrowser();
  page = await browser.newPage({locale:'en-US',viewport:size,reducedMotion:'reduce',hasTouch:true});
  page.setDefaultTimeout(15_000);
  page.on('pageerror', error => errors.push(error.name));
  await connectWithLocalLaunch(page,service.launchUrl);
  const workspace = await fixtureDefaultWorkspace(page, service.home);
  const selector = page.locator('[data-action="model-options"]');
  const menu = page.locator('.rsi-model-menu');
  const toggle = page.getByRole('switch',{name:'Enable agent teamwork'});
  const panel = page.locator('[data-session-panel]');
  const section = panel.locator('[data-panel-section="shared-tasks"]');
  const open = async () => {
    await selector.click();
    const cell = menu.locator('[data-model-menu-pane="agent-team"]:visible');
    await cell.focus();
    assert.equal(await cell.evaluate(el => el === document.activeElement),true);
    await page.keyboard.press('Enter');
    await waitUntil(() => toggle.evaluate(el => !el.disabled && el === document.activeElement),
      'Team switch receives focus after opening the team pane');
  };
  await page.locator('[data-action="new-session"]').click();
  const conversation = page.locator('.rsi-session-item.is-active');
  await conversation.waitFor();
  await open();
  assert.equal(await toggle.isChecked(),false);
  await toggle.press('Space');
  await waitUntil(() => toggle.isChecked(), 'enabled in saved projection');
  await capture('menu',menu);
  await page.keyboard.press('Escape');
  const prompt = live
    ? 'Call team_task_create once. Set subject exactly to "Verify the release checklist" and description to "Report the observed result." Leave this task pending. Do not call other tools. Reply TEAM_CREATED after success.'
    : 'Review the shared task board.';
  await page.locator('[data-composer-input]').fill(prompt);
  await page.locator('[data-action="send-prompt"]').click();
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
  assert.equal(await rows.count(),live ? 1 : 4);
  if (!live) {
    assert.equal(await rows.first().getAttribute('data-status'),'in_progress');
    await section.getByRole('button',{name:'Show all 11'}).click();
    assert.equal(await rows.count(),11);
    assert.equal(await rows.last().getAttribute('data-status'),'completed');
    const show = panel.locator('[data-action=session-details]');
    await show.click();
    assert.deepEqual(await panel.locator('.rsi-session-paths li').allTextContents(), [workspace.coordinates.path]);
    await show.click();
    assert.equal(await rows.count(),11);
    await section.getByRole('button',{name:'Show fewer'}).click();
  }
  await capture('board',panel);
  const first = rows.first().locator('button').first();
  const detail = section.locator('.rsi-team-detail');
  const description = 'Report the observed result.';
  assert.equal(await detail.count(), 0);
  await panel.locator('[data-action="session-details"]').focus();
  await page.keyboard.press('Tab');
  assert.ok(await panel.locator('[data-action=edit-workspace]').evaluate(el => el === document.activeElement));
  await page.keyboard.press('Tab');
  const group = section.locator('[data-section-collapse="shared-tasks"]');
  assert(await group.evaluate(el => el === document.activeElement));
  await group.press('Enter');
  await first.waitFor({state:'hidden'});
  assert.equal(await group.getAttribute('aria-expanded'), 'false');
  await group.press('Space');
  await first.waitFor();
  assert.equal(await group.getAttribute('aria-expanded'), 'true');
  await page.keyboard.press('Tab');
  assert(await first.evaluate(el => el === document.activeElement && el.matches(':focus-visible')));
  const state = live ? 'Pending' : 'In progress';
  const owner = live ? 'Unassigned' : 'Lead';
  assert.equal(await first.locator('small').textContent(), state + ' · ' + owner);
  await page.keyboard.press('Enter');
  await detail.getByText(description, {exact:true}).waitFor();
  assert.equal(await first.getAttribute('aria-expanded'), 'true');
  assert(await first.evaluate(el => el === document.activeElement));
  assert.equal(await first.locator('small').innerText(), state);
  assert.equal(await detail.locator('.rsi-team-owner').innerText(), 'Owner: ' + owner);
  await capture('detail',panel);
  const focus = await first.evaluate(el => {
    const style = getComputedStyle(el);
    const ring = parseFloat(style.outlineWidth);
    const offset = parseFloat(style.outlineOffset);
    const bottom = el.closest('section').querySelector('[data-section-collapse="shared-tasks"]').getBoundingClientRect().bottom;
    return {ring, clear:el.getBoundingClientRect().top - ring - offset >= bottom};
  });
  assert(focus.ring >= 2 && focus.clear, 'Keyboard outline must not overlap the progress label');
  metrics.focus = focus;
  if (!live) {
    const blocked = section.getByRole('button',{name:/Review keyboard navigation.*Blocked/});
    await blocked.press('Space');
    await detail.getByText('Check <details> as text.', {exact:false}).waitFor();
    assert.equal(await detail.count(), 1);
    assert.equal(await detail.locator('details').count(), 0);
    assert.equal(await first.getAttribute('aria-expanded'), 'false');
    await blocked.press('Space');
  } else {
    await first.press('Space');
  }
  assert.equal(await detail.count(), 0);
  await service.restart();
  await connectWithLocalLaunch(page,service.launchUrl);
  await openWorkspaceSession(page, workspace, sessionId);
  await section.getByText(subject,{exact:true}).waitFor();
  await page.setViewportSize({width:390,height:844});
  await emulateTheme(page, 'dark');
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
  await page.locator('[data-action=toggle-session-panel]').click();
  await section.getByText(subject,{exact:true}).waitFor();
  await capture('restored-mobile',panel);
  const touch = live ? first : section.getByRole('button',{name:/Review keyboard navigation.*Blocked/});
  const targetHeights = await rows.locator(':scope > button').evaluateAll(nodes =>
    nodes.map(node => node.getBoundingClientRect().height));
  assert.equal(targetHeights.length, live ? 1 : 4);
  assert(targetHeights.every(height => height >= 44), 'All task rows need touch targets');
  metrics.minimumTaskHeight = Math.min(...targetHeights);
  await touch.tap();
  await detail.getByText(live ? description : 'Check <details> as text.').waitFor();
  await capture('detail-mobile',panel);
  const revealed = await detail.evaluate(el => {
    const clip = el.closest('[data-session-panel]').getBoundingClientRect();
    const content = el.getBoundingClientRect();
    const row = el.previousElementSibling.getBoundingClientRect();
    return {top:Math.round(row.top - clip.top), visible:Math.round(Math.min(content.bottom,clip.bottom)-content.top),
      height:Math.round(content.height)};
  });
  assert(revealed.top >= -1 && revealed.visible >= Math.min(60,revealed.height),
    'Expanding a task reveals the first lines with its control: ' + JSON.stringify(revealed));
  metrics.revealed = revealed;
  assert.equal(await detail.evaluate(el => el.scrollWidth - el.clientWidth), 0);
  assert.deepEqual(errors,[]);
  await writeBrowserResult(join(report,'result.json'), browser, {
    live,platform:process.platform,usage,mockRequests:service.provider.requests.length,results:results.length,
    restored:true,confirmedDisable:true,cancelKeepsMode:true,keyboardFocus:true,metrics,
  });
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
