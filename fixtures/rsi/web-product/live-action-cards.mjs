import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { finishFixture } from './cleanup.mjs';
import { liveFixture } from './live-fixture.mjs';
import { closePaired } from './paired-env.mjs';
import { waitUntil } from './service.mjs';
import {
  connectWithLocalLaunch, isSessionSettled, launchBrowserOptions, protocols, registerWorkspace, rsiApi, waitForWorkbench,
} from './workbench-browser.mjs';

const fixture = await liveFixture({ localWeb: true });
const { service, report, model } = fixture;
const viewport = { width: 1440, height: 900 };
const producer = 'rsi.action-cards';
async function records(page, target) {
  const result = await rsiApi(page, protocols.session, 'session', 'plugin-records', 1, 'read', {target, input:null});
  assert.equal(result.status, 200);
  return result.body.body;
}

let browser, failure, phase = 'launch';
try {
  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({ locale: 'en', viewport });
  const page = await context.newPage();
  await connectWithLocalLaunch(page, service.launchUrl);
  await registerWorkspace(page, service.workspace);
  await page.reload();
  await waitForWorkbench(page);
  phase = 'live proposal';
  const offer = {action:'create_personalized_page', title:'Garden notes', brief:'Keep this planting reminder handy.',
    details:{slot:'sidebar-left', initialContent:'## Spring\n\nCheck the seedlings.'}};
  const input = page.locator('textarea[name="prompt"]');
  await input.fill(['Return exactly the following four lines of Markdown, preserving the tilde fence and JSON.',
    'Do not invoke tools. Start with the line "Here is a page." and include no other explanation.',
    'Here is a page.', '~~~action-card', JSON.stringify(offer), '~~~'].join('\n'));
  await input.press('Enter');
  const create = page.locator('[data-action="create-page"]');
  await create.waitFor({timeout:120_000});
  const target = await page.locator('.rsi-session-item[data-session-id]').first().getAttribute('data-session-id');
  assert.ok(target);
  await waitUntil(() => isSessionSettled(page, target), 'live turn settlement', 60_000);
  const history = await rsiApi(page, protocols.session, 'session', 'conversation-history', 12, 'read',
    {target,input:{before:null,limit:32,include_inherited:true}});
  assert.equal(history.status, 200);
  const answer = history.body.body.entries.findLast(entry => entry.role === 'assistant');
  assert.ok(answer?.text.includes('action-card') && answer.text.includes('Check the seedlings.'));
  assert.ok(!(await page.locator('.rsi-entry-assistant .rsi-entry-body').last().innerText()).includes('action-card'));
  phase = 'create page';
  const second = await context.newPage();
  await second.goto(page.url());
  await waitForWorkbench(second);
  const stale = await records(second, target);
  const placement = page.locator('.rsi-action-card select');
  assert.equal(await placement.inputValue(), 'sidebar-left');
  await placement.selectOption('sidebar-right');
  await create.click();
  const view = '.rsi-card-page[data-placement="sidebar-right"]';
  await page.locator(view).getByText('Check the seedlings.').waitFor();
  await page.screenshot({path:join(report,'created.png')});
  await page.keyboard.press('Escape');
  await page.locator(view).waitFor({state:'hidden'});
  phase = 'stale decision';
  const conflict = await rsiApi(second, protocols.session, 'session', 'append-plugin-records', 1, 'mutation',
    {target,input:{producer,request_id:randomUUID().replaceAll('-',''),expected_revision:stale.revision,
      checkpoint:{session:target,decisions:{}}}});
  assert.equal(conflict.status, 200);
  assert.equal(conflict.body.body.status, 'conflict');
  const saved = await records(page, target);
  assert.equal(saved.revision, conflict.body.body.view.revision);
  assert.deepEqual(saved.state.producers[producer].checkpoint.decisions,
    {[answer.fact_seq]:{phase:'created',slot:'sidebar-right'}});
  phase = 'durable reopen';
  await context.close();
  await service.restart();
  const reopened = await browser.newPage({locale:'en',viewport});
  await connectWithLocalLaunch(reopened, service.launchUrl);
  await waitForWorkbench(reopened);
  await reopened.locator('.rsi-session-item[data-session-id="' + target + '"]').click();
  await reopened.locator('[data-action="open-page"]').press('Enter');
  await reopened.locator(view).getByRole('heading',{name:'Spring'}).waitFor();
  assert.equal((await records(reopened,target)).revision, saved.revision);
  await reopened.keyboard.press('Escape');
  await reopened.locator('[data-action="undo-card"]').click();
  await reopened.locator('[data-action="create-page"]').waitFor();
  assert.deepEqual((await records(reopened,target)).state.producers[producer].checkpoint.decisions, {});
  await reopened.screenshot({path:join(report,'undone.png')});
  assert.equal(service.provider.requests.length, 0);
  await writeFile(join(report,'result.json'),JSON.stringify({
    passed:true,platform:process.platform,model,browser:browser.version(),viewport,
    full_fence_in_history:true, placement:'sidebar-right', stale_write_rejected:true,
    open_after_restart_without_write:true, undo_after_restart:true, deterministic_provider_calls:service.provider.requests.length,
  },null,2));
} catch (error) {
  failure = new Error('Live action cards failed during ' + phase + ' (' + error.name + ')');
  throw failure;
} finally {
  await finishFixture(failure, () => browser?.close(), () => fixture.close(), closePaired);
}
