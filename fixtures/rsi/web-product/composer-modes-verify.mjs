import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithLocalLaunch, launchWorkbenchBrowser, writeBrowserResult, openWorkspaceSession, registerWorkspace, selectBlankWorkspace, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a report directory');
await mkdir(report, {recursive:true});
let service, browser;
let stage = 'launch';
try {
  let source;
  let referenced = 0;
  service = await startService({
    binary:paired.binary, assets:paired.assets, report, localWeb:true,
    onRequest({messages}) {
      if (!source) return;
      for (const message of messages) {
        if (message.role !== 'user') continue;
        const text = typeof message.content === 'string' ? message.content : message.content.map(part => part.text).join('');
        if (text.includes('Referenced conversation data from ' + source + ' through record ')
          && text.includes('Show a Markdown example')) referenced++;
      }
    },
  });
  browser = await launchWorkbenchBrowser();
  const page = await browser.newPage({locale:'en', viewport:{width:1440,height:900}});
  await connectWithLocalLaunch(page, service.launchUrl);
  const workspace = await registerWorkspace(page, service.workspace);
  await page.reload();
  await waitForWorkbench(page);
  await selectBlankWorkspace(page, workspace.id);
  await page.locator('button[data-action="new-session"]').click();
  await page.locator('[data-action="conversation-actions"]').waitFor();
  const prompt = page.locator('[data-composer-input]');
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
  await openWorkspaceSession(page, workspace, id);
  await leave.waitFor();
  await page.setViewportSize({width:390,height:844});
  await leave.press('Tab');
  await page.keyboard.press('Shift+Tab');
  assert(await leave.evaluate(el => el.matches(':focus-visible')));
  assert.match(await leave.getAttribute('title'), /\/plan off/);
  const glyph = leave.locator('svg:visible');
  assert.equal(await glyph.count(), 1);
  assert.equal(await glyph.getAttribute('data-icon'), 'close');
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({path:join(report,'published-compact.png')});
  stage = 'published plan exit';
  await leave.press('Enter');
  await leave.waitFor({state:'hidden'});
  assert(await prompt.evaluate(el => el === document.activeElement));
  assert.equal(service.provider.requests.length, 1);
  stage = 'create goal with ongoing work';
  await prompt.fill('/goal');
  await page.getByRole('option',{name:/\/goal\b/}).click();
  const goal = page.getByRole('region',{name:'Goal',exact:true});
  const editor = goal.getByRole('textbox',{name:'Objective'});
  const rounds = goal.getByRole('spinbutton',{name:'Maximum automatic rounds'});
  assert.equal(await rounds.inputValue(), '');
  await rounds.fill('3');
  await editor.fill('UI Goal hold: verify keyboard controls');
  await editor.press('Enter');
  await page.locator('.rsi-entry-assistant').filter({hasText:'Waiting for fixture release.'}).last().waitFor();
  await goal.getByRole('button',{name:'Pause',exact:true}).click();
  service.provider.release('UI Goal hold');
  await goal.getByText('Paused goal',{exact:true}).waitFor();
  await page.screenshot({path:join(report,'goal-paused.png')});
  stage = 'reopen paused goal';
  await page.setViewportSize({width:1440,height:900});
  await page.reload();
  await waitForWorkbench(page);
  await openWorkspaceSession(page, workspace, id);
  await goal.getByText('Paused goal',{exact:true}).waitFor();
  stage = 'edit goal and clear';
  await goal.getByRole('button',{name:'Edit goal'}).click();
  assert.equal(await rounds.inputValue(), '3');
  await rounds.fill('4');
  await editor.fill('Document the verified outcome');
  await editor.press('Enter');
  await goal.getByText('Document the verified outcome',{exact:true}).waitFor();
  await goal.getByRole('button',{name:'Edit goal'}).click();
  assert.equal(await rounds.inputValue(), '4');
  await page.setViewportSize({width:390,height:844});
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.screenshot({path:join(report,'goal-editor-compact.png')});
  await goal.getByRole('button',{name:'Cancel',exact:true}).click();
  await goal.getByRole('button',{name:'Clear goal'}).click();
  await goal.waitFor({state:'hidden'});
  assert.equal(service.provider.requests.length, 2);
  stage = 'failed tool request';
  await prompt.fill('Request the unavailable tool.');
  await page.locator('[data-action="send-prompt"]').click();
  const explanation = page.locator('.rsi-turn-outcome, [data-action="toggle-turn-fold"]')
    .filter({hasText:'The requested tool is unavailable in this session. Check the available tools and try again.'});
  for (const phase of ['live','reopen']) {
    if (phase === 'reopen') {
      await page.reload();
      await waitForWorkbench(page);
      await page.locator('[data-action=toggle-navigation][aria-expanded=false]:visible').first().click();
      await openWorkspaceSession(page, workspace, id);
    }
    await explanation.waitFor().catch(async error => {
      await page.screenshot({path:join(report,'failure-'+phase+'-missing.png')});
      throw error;
    });
    await explanation.scrollIntoViewIfNeeded();
    assert(await explanation.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth));
    assert.doesNotMatch(await page.locator('.rsi-transcript').innerText(), /unavailable_fixture_tool/);
    await page.screenshot({path:join(report,'failure-' + phase + '.png')});
  }
  assert.equal(service.provider.requests.length, 3);
  stage = 'stage conversation reference';
  await page.setViewportSize({width:1440,height:900});
  await page.locator('[data-action="new-session"]').click();
  await page.locator('.rsi-session-item.is-active:not([data-session-id="' + id + '"])').waitFor();
  source = id;
  await prompt.fill('@');
  await page.locator('[data-trigger-kind="session"]').click();
  const reference = page.locator('[data-session-ref-id="' + id + '"]');
  await reference.waitFor();
  const send = page.locator('[data-action="send-prompt"]');
  await page.locator('[data-action="send-prompt"]:enabled').waitFor();
  await page.screenshot({path:join(report,'conversation-reference.png')});
  stage = 'submit conversation reference';
  await prompt.fill('Summarize the referenced conversation');
  await send.click();
  await reference.waitFor({state:'hidden'});
  await page.locator('.rsi-entry-assistant').first().waitFor();
  assert.equal(referenced, 1);
  assert.equal(service.provider.requests.length, 4);
  await writeBrowserResult(join(report,'result.json'), browser, {platform:process.platform,draft_enter_exit:true,
    conversation_references:referenced,
    draft_model_requests:0,published_after_reload:true,compact_keyboard_exit:true,
    plan_model_requests:1, goal_model_requests:1, goal_paused_reopened_edited_cleared:true,
    failed_turn_explained_live_and_reopened:true, goal_round_limit_created:3,goal_round_limit_after_edit:4});
} catch (error) {
  console.error('Failed during '+stage);
  throw error;
} finally {
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
