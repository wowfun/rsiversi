import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  connectWithLocalLaunch, fixtureDefaultWorkspace, isSessionSettled, launchWorkbenchBrowser,
  protocols, readSessionHistory, rsiApi, writeBrowserResult,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
let service, browser, page;
try {
  await mkdir(report);
  service = await startService({binary:paired.binary, assets:paired.assets, report, localWeb:true, foregroundHost:true});
  browser = await launchWorkbenchBrowser();
  page = await browser.newPage({locale:'en-US', viewport:{width:1440,height:900}, reducedMotion:'reduce'});
  page.setDefaultTimeout(12000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.name));
  await connectWithLocalLaunch(page,service.launchUrl);
  await fixtureDefaultWorkspace(page,service.home);
  const prompt = page.locator('[data-composer-input]');
  await prompt.fill('Please inspect a child task');
  await page.locator('[data-action=send-prompt]').click();
  const parent = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
  await waitUntil(() => isSessionSettled(page,parent), 'parent completion');
  const tree = await rsiApi(page,protocols.session,'session','agent-subtree',1,'read',{target:parent,input:null});
  assert.equal(tree.status,200);
  assert.equal(tree.body.body.descendants.length,1);
  const [child] = tree.body.body.descendants;
  assert.equal(child.execution_owner.kind,'turn_activation');
  const id = child.status.session_id;
  await waitUntil(() => isSessionSettled(page,id), 'child completion');
  const facts = async target => (await readSessionHistory(page,target)).facts.map(f => f.body ?? f);
  const terminals = async () => (await facts(id)).filter(f => f.type === 'turn_terminal').map(f => f.outcome.status);
  const claimed = rows => rows.filter(f => f.type === "input_message_claimed");
  const human = rows => claimed(rows).filter(f => f.source.type === "human").map(f => f.content[0].text);
  const parentBefore = human(await facts(parent));
  await prompt.fill('Keep these notes');
  const toggle = page.locator('[data-action=toggle-session-panel]');
  if (await toggle.getAttribute('aria-expanded') === 'true') await toggle.click();
  await toggle.click();
  const agents = page.locator('[data-panel-section=activity]');
  await agents.locator('.rsi-open-subagent').first().click();
  const pane = page.locator('.rsi-child-chat');
  await pane.locator('.rsi-quote-answer').first().waitFor();
  const history = await rsiApi(page,protocols.session,'session','conversation-history',16,'read',
    {target:id,input:{before:null,limit:32,include_inherited:false}});
  const message = history.body.body.entries.findLast(row => row.role === 'assistant').fact_seq;
  const childTokens = pane.locator('[data-composer-stat=usage] button');
  await childTokens.waitFor();
  assert.match(await childTokens.getAttribute("aria-label"),/50 tok/);
  await childTokens.click();
  const details = pane.locator('.rsi-stat-popup:popover-open');
  assert.equal(await details.locator("dd").first().innerText(),"50");
  await page.keyboard.press("Escape");
  assert(await childTokens.evaluate(button=>document.activeElement===button));
  const rating = pane.getByRole('button',{name:'Helpful',exact:true}).last();
  const read = async target => {
    const result = await rsiApi(page,protocols.session,'session','message-feedback',1,'read',{target,input:message});
    assert.equal(result.status,200);
    return result.body.body;
  };
  await rating.click();
  const dialog = pane.locator('dialog.rsi-feedback');
  await dialog.locator('button[type="submit"]').click();
  await dialog.waitFor({state:'detached'});
  const saved = await read(id);
  assert.equal(saved.value.rating,'positive');
  assert.equal(await read(parent),null);
  assert.equal(await rating.getAttribute('aria-pressed'),'true');
  assert(await rating.evaluate(button=>button===document.activeElement));
  await page.screenshot({path:join(report,'child-rating.png')});
  await rating.click();
  await waitUntil(async () => await rating.getAttribute('aria-pressed') === 'false', 'child retraction');
  assert.equal(await read(id),null);
  await pane.locator('.rsi-quote-answer').first().click();
  assert.equal(await prompt.evaluate(field => field.value),'Keep these notes');
  assert.equal(await page.locator('.rsi-quote-chip').count(),1);
  const input = pane.locator('textarea');
  await input.fill('Check the release notes');
  await input.press('Enter');
  await waitUntil(async () => (await terminals()).length === 2, 'follow-up completion');
  await pane.locator('.rsi-quote-answer').nth(1).waitFor();
  await pane.locator('[data-composer-stat=usage] button').filter({hasText:"100 tok"}).waitFor();
  await page.screenshot({path:join(report,'child-answered.png')});
  if (await toggle.getAttribute('aria-expanded') === 'true') await toggle.click();
  const badge = toggle.locator('.rsi-session-panel-badge');
  await input.fill('Please hold this turn');
  await input.press('Enter');
  await badge.waitFor();
  assert.equal(await badge.textContent(),'1');
  assert.match(await toggle.getAttribute('aria-description'),/Subagents.*1/);
  await pane.getByRole('button',{name:'Stop',exact:true}).click();
  await waitUntil(async () => (await terminals()).length === 3, 'child Stop');
  await badge.waitFor({state:'hidden'});
  const outcomes = await terminals();
  assert.deepEqual(outcomes,['completed','completed','cancelled']);
  const parentFacts = await facts(parent);
  assert.deepEqual(parentBefore,['Please inspect a child task']);
  assert.deepEqual(human(parentFacts),parentBefore);
  assert.deepEqual(human(await facts(id)),['Check the release notes','Please hold this turn']);
  assert.equal(await prompt.evaluate(field => field.value),'Keep these notes');
  assert.equal(await page.evaluate(() => Boolean(window.untrustedExecuted)),false);
  assert.deepEqual(errors,[]);
  await writeBrowserResult(join(report,'result.json'),browser,{
    execution:child.execution_owner.kind, outcomes, parentSources:claimed(parentFacts).map(f=>f.source.type),
    rating:{fact:message,version:saved.version,retracted:true,parentUnchanged:true},
    childTokenTotals:[50,100],
    parentInputs:parentBefore, childInputs:human(await facts(id)),
    quotes:await page.locator('.rsi-quote-chip').count(), answers:await pane.locator('.rsi-quote-answer').count(),
  });
} catch (error) {
  await page?.screenshot({path:join(report,'failed.png'),timeout:3000}).catch(()=>{});
  throw error;
} finally {
  try {await browser?.close();}
  finally {try {await service?.close();} finally {await closePaired();}}
}
