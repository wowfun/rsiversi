import { paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { startService, waitUntil } from './service.mjs';
import { configureProgram, nativePrograms } from './program-fixture.mjs';
import {
  chooseConversationAction,
  connectWithLocalLaunch,
  createWorkspaceSession,
  launchBrowserOptions,
  protocols,
  readSessionHistory,
  rsiApi,
  submitSessionPrompt,
} from './workbench-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';
import { inspectWorkflowExtension } from './service-extensions-browser.mjs';
import { cleanupAll } from './cleanup.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report && process.env.RSI_TEST_NODE, 'new report and explicit RSI_TEST_NODE required');
await mkdir(report, { recursive: false });
const binary = process.env.RSI_WEB_BINARY ?? paired.binary;
const assets = process.env.RSI_WEB_ASSETS ?? paired.assets;
await writeFile(join(report, 'binary.json'), JSON.stringify({ sha256: await paired.sha256() }));

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!browserNames(process.env.RSI_WEB_BROWSER).includes(name)) continue;
  const folder = join(report, name);
  await mkdir(folder);
  let service, browser, page;
  const errors = [];
  try {
    service = await startService({
      binary,
      assets,
      report: folder,
      localWeb: true,
      foregroundHost: true,
      configure: configureProgram,
    });
    browser = await engine.launch(launchBrowserOptions());
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    await connectWithLocalLaunch(page, service.launchUrl);
    const { sessionId, target, workspace } = await createWorkspaceSession(page, service.workspace);
    async function latestRun() {
      const response = await rsiApi(page, protocols.session, 'session', 'list-workflows', 3, 'read',
        { target, input: { cursor: null, limit: 1 } });
      assert.equal(response.status, 200, response.rawText);
      return response.body.body.runs[0];
    }
    await submitSessionPrompt(page, sessionId, 'WORKFLOW_FIXTURE_COMPLETE');

    let completed;
    await waitUntil(
      async () => {
        completed = await latestRun();
        if (!completed?.outcome) return false;
        assert.equal(completed.outcome.status, 'completed', JSON.stringify(completed.outcome));
        return true;
      },
      'canonical workflow completion',
      90_000,
    );
    await waitUntil(async () => {
      const {facts} = await readSessionHistory(page, sessionId);
      const events = facts.map(fact => fact.body ?? fact);
      const notice = events.find(event => event.type === 'input_message_claimed'
        && event.source.type === 'program' && event.source.source.run_id === completed.run_id);
      if (!notice) return false;
      const settlement = events.find(event => event.type === 'turn_terminal' && event.turn_id === notice.turn_id);
      if (!settlement) return false;
      assert.equal(settlement.outcome.status, 'completed');
      return true;
    }, 'parent settled the first workflow completion notice');
    await service.restart();
    await connectWithLocalLaunch(page, service.launchUrl);
    const restored = await latestRun();
    assert.equal(restored?.run_id, completed.run_id);
    assert.deepEqual(restored.outcome, completed.outcome);
    const toggle = page.locator(`[data-action="toggle-workspace"][data-workspace-id="${workspace.id}"]`);
    await toggle.waitFor();
    if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.click();
    await page.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
    const serviceView = await inspectWorkflowExtension(page, 'Completed · Collect evidence · 2/2 children settled');
    assert.equal(serviceView.id, restored.run_id);
    assert(serviceView.script.startsWith("await workflow.phase('Collect evidence'"));
    const call = page.locator('details[data-tool-name="run_workflow"]');
    const fold = page.locator('[data-action="toggle-turn-fold"][aria-expanded="false"]');
    if (!await call.isVisible() && await fold.count()) await fold.last().click();
    await call.locator(':scope > summary').press('Enter');
    const detail = call.locator('.rsi-workflow-detail');
    await detail.locator('li').nth(1).waitFor();
    const record = await rsiApi(page, protocols.session, 'session', 'read-workflow', 2, 'read',
      {target, input:{run_id:restored.run_id, expected_control_seq:restored.control_seq,
        children_offset:0, result_offset:null, script_offset:null}});
    assert.equal(record.status, 200);
    const members = record.body.body.children.map(child => child.session_id);
    assert.equal(new Set(members).size, 2);
    const labels = ['Child 1', 'Child 2'];
    assert.deepEqual(await detail.locator('li button').allTextContents(), labels);
    const visibleDetail = await detail.innerText();
    assert(members.every(id => !visibleDetail.includes(id)), 'Workflow rows exposed raw Session IDs');
    assert.equal(await detail.locator('li').filter({hasText:'Completed'}).count(), 2);
    await page.screenshot({ path: join(folder, 'reopened-workflow-chat.png') });
    const pane = page.getByRole('region', { name: 'Child conversation', exact: true });
    const childValues = [];
    for (const [index, child] of (await detail.getByRole('button', { name: /^Child [12]$/ }).all()).entries()) {
      await child.click();
      const result = pane.locator('details[data-tool-name="report_result"]');
      await result.locator('summary').press('Enter');
      const output = result.locator('.rsi-tool-output');
      await output.waitFor();
      const history = await rsiApi(page, protocols.session, 'session', 'conversation-history', 11, 'read',
        { target: members[index], input: { before: null, limit: 32, include_inherited: false } });
      assert.equal(history.status, 200);
      const rows = history.body.body.entries;
      assert.equal(await pane.locator('ol > li').count(), rows.length);
      const recorded = rows.find(row => row.tool_name === 'report_result');
      const value = recorded.tool_result.value.n;
      assert.equal(typeof value, 'number');
      assert.deepEqual(JSON.parse(await output.textContent()), recorded.tool_result.value);
      childValues.push(value);
      assert.equal(await pane.getByText('WORKFLOW_FIXTURE_COMPLETE', { exact: true }).count(), 0);
      assert.equal(await pane.locator('textarea').count(), 0);
      assert.equal(await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id'), sessionId);
      if (index === 0) await page.screenshot({ path: join(folder, 'reopened-child-chat.png') });
      await page.locator('#rsi-inspector .rsi-dock-header').getByRole('button', { name: 'Close', exact: true }).click();
    }
    assert.deepEqual(childValues.toSorted((a, b) => a - b), [19, 23]);
    await call.locator(':scope > summary').press('Space');
    await chooseConversationAction(page, '[data-dock-tab="tasks"]');
    const workflows = page.getByRole('region', { name: 'Conversation workflows' });
    await workflows.getByText('Completed', { exact: true }).waitFor();
    await workflows.locator('summary').first().press('Enter');
    const taskChildren = workflows.getByRole('button', { name: /^Child [12]$/ });
    await taskChildren.nth(1).waitFor();
    assert.deepEqual(await taskChildren.allTextContents(), labels);
    assert.equal(await workflows.locator('.rsi-workflow-detail li').filter({hasText:'Completed'}).count(), 2);
    await page.screenshot({ path: join(folder, 'completed-wide.png') });
    await taskChildren.nth(1).press('Enter');
    const selectedResult = pane.locator('details[data-tool-name="report_result"]');
    await selectedResult.locator('summary').press('Enter');
    assert.deepEqual(JSON.parse(await selectedResult.locator('.rsi-tool-output').innerText()), {n:childValues[1]});
    await chooseConversationAction(page, '[data-dock-tab="tasks"]');

    await submitSessionPrompt(page, sessionId, 'WORKFLOW_FIXTURE_CANCEL', 'next_turn');

    let running;
    await waitUntil(async () => {
      running = await latestRun();
      return running?.run_id !== completed.run_id && running?.phase === 'Await cancellation';
    }, 'background workflow reached its cancellation phase');
    await waitUntil(async () => (await nativePrograms(service)).length === 1, 'one live Node');
    const identity = (await nativePrograms(service))[0];

    await chooseConversationAction(page, '[data-action="service-extensions"]');
    const extension = page.locator('dialog.rsi-service-extensions[open]');
    await extension.getByRole('button', {name:'Workflows', exact:true}).click();
    const runRow = extension.locator('.rsi-surface-field-row')
      .filter({has:page.getByText('Workflow 1', {exact:true})});
    await runRow.getByText(/running · Await cancellation/i).waitFor();
    assert.equal(await extension.getByText(running.run_id, {exact:false}).count(), 0);
    assert.equal(await extension.getByText(/accepted \d+|control \d+/i).count(), 0);
    await extension.getByRole('button', {name:'Open workflow 2', exact:true}).waitFor();
    const stopped = await rsiApi(page, protocols.session, 'session', 'cancel-workflow', 2, 'mutation',
      { target, input: running.run_id });
    assert.equal(stopped.status, 200);
    let cancelled;
    await waitUntil(async () => {
      cancelled = await latestRun();
      if (cancelled?.run_id !== running.run_id || !cancelled.outcome) return false;
      assert.equal(cancelled.outcome.status, 'cancelled');
      return true;
    }, 'recorded workflow cancellation');
    await waitUntil(async () => {
      try { process.kill(identity.pid, 0); return false; }
      catch (err) { return err.code === 'ESRCH'; }
    }, 'actual Node reaped');

    await runRow.getByText('Cancelled · Await cancellation', {exact:true}).waitFor();
    await page.screenshot({ path: join(folder, 'cancelled-extension.png') });
    await extension.getByRole('button', {name:'Open workflow 1', exact:true}).click();
    await extension.getByText(running.run_id, {exact:true}).waitFor();
    await extension.getByText('Cancelled', {exact:true}).waitFor();
    await page.keyboard.press('Escape');
    await extension.waitFor({state:'detached'});
    await workflows.getByRole('button', { name: 'Refresh' }).click();
    await workflows.getByText('Cancelled', { exact: true }).waitFor();
    await page.screenshot({ path: join(folder, 'cancelled-wide.png') });
    assert.deepEqual(errors, []);
    results.push({
      scope: 'tasks-panel',
      browser: name,
      version: browser.version(),
      node: identity,
      completed: { run_id: completed.run_id, status: completed.outcome.status, members, childValues },
      cancelled: { run_id: cancelled.run_id, status: cancelled.outcome.status, extensionUpdated: true, openedExactRun: true, setupVerified: true },
      ok: true,
    });
  } catch (error) {
    await recordTaskFailure(page, folder, { error: String(error), errors });
    throw error;
  } finally {
    await cleanupAll(() => browser?.close(), () => service?.close());
  }
}

await writeFile(join(report, 'result.json'), JSON.stringify({ ok: true, family: paired.family, results }, null, 2));
