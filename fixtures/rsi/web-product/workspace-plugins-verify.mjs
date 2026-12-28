import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithDeviceReceipt, launchWorkbenchBrowser, writeBrowserResult, protocols, registerWorkspace, rsiApi, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a new report directory');
await mkdir(report, {recursive:true});
let browser, service;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, async configure({workspace}) {
    const dir = join(workspace, '.rsi/plugins/release-notes');
    await mkdir(dir, {recursive:true});
    await writeFile(join(dir, 'plugin.json'), JSON.stringify({
      format_version:1, id:'release-notes', title:'Release notes', kind:'declarative', slot:'transcript_card',
      actions:{review:{kind:'prefill_prompt', template:'Review the release'}},
    }));
    await writeFile(join(dir, 'view.json'), JSON.stringify({title:'Release notes', elements:[{kind:'button',label:'Review',action:'review'}]}));
  }});
  browser = await launchWorkbenchBrowser();
  async function device(label) {
    const context = await browser.newContext({ignoreHTTPSErrors:true, locale:'en', viewport:{width:1440,height:900}});
    const page = await context.newPage();
    const reads = {plugins:0, inventory:0, subscriptions:0};
    function track(path) {
      if (path.endsWith('/workspace-plugins/list/1/read')) reads.plugins++;
      if (path.endsWith('/workspace/list/7/read')) reads.inventory++;
      if (path.endsWith('/workspace/observe/1/stream')) reads.subscriptions++;
    }
    page.on('request', request => track(new URL(request.url()).pathname));
    page.on('websocket', socket => socket.on('framesent', ({payload}) => {
      if (typeof payload === 'string' && payload.startsWith('01:')) track(payload.split('\n',1)[0]);
    }));
    await connectWithDeviceReceipt(page, service.origin, service.register(label));
    return {page, reads};
  }
  const {page:editor, reads:editorReads} = await device('approval editor');
  const {page:viewer, reads:viewerReads} = await device('approval observer');
  const {id} = await registerWorkspace(editor, service.workspace);
  const heading = page => page.locator(`[data-action="toggle-workspace"][data-workspace-id="${id}"]`);
  for (const page of [editor,viewer]) await heading(page).waitFor();
  const edit = await rsiApi(editor, protocols.workspace, 'workspace', 'update', 7, 'mutation',
    {id, name:'Shared release notes'});
  assert.equal(edit.status, 200, edit.rawText);
  for (const page of [editor,viewer]) {
    await page.locator('.rsi-workspace-row').filter({has:heading(page),hasText:'Shared release notes'}).waitFor();
    await page.locator('.rsi-workspace-row').filter({has: page.locator('[data-action="new-workspace-session"][data-workspace-id="' + id + '"]')}).hover();
    await page.locator('[data-action="new-workspace-session"][data-workspace-id="' + id + '"]').click();
    await page.locator('[data-action="open-plugins"]').click();
    await page.locator('[data-plugin-tab="workspace"]').click();
    await page.getByRole('button',{name:'Approve',exact:true}).waitFor();
  }
  assert(editorReads.plugins > 0, 'opening the management tab must read the current workspace files');
  const before = editorReads.plugins;
  await editor.getByRole('button',{name:'Approve',exact:true}).click();
  const disable = '[data-action="disable-workspace-plugin-release-notes"]';
  await viewer.locator(disable).waitFor();
  await viewer.screenshot({path:join(report,'approved.png')});
  await editor.locator(disable).click();
  await viewer.locator('[data-action="enable-workspace-plugin-release-notes"]').waitFor();
  await editor.locator('[data-action="enable-workspace-plugin-release-notes"]').waitFor();
  await viewer.screenshot({path:join(report,'disabled.png')});
  await editor.locator('[data-action="enable-workspace-plugin-release-notes"]').click();
  await viewer.locator(disable).waitFor();
  await viewer.locator('[data-action="close-plugins"]').click();
  const review = viewer.locator('[data-surface-id="release-notes"]').getByRole('button', {name:'Review',exact:true});
  const prompt = viewer.locator('[data-composer-input]');
  const retained = await review.elementHandle();
  await review.click();
  await viewer.waitForFunction(() => document.querySelector('[data-composer-input]').value === 'Review the release');
  await prompt.fill('Keep this draft');
  await review.focus();
  await editor.locator(disable).click();
  await review.waitFor({state:'detached'});
  await viewer.locator('[data-composer-input]:focus').waitFor();
  await retained.evaluate(button => button.click());
  await retained.dispose();
  assert.equal(await prompt.evaluate(field => field.value), 'Keep this draft');
  await viewer.screenshot({path:join(report,'retired.png')});
  const mutationReads = editorReads.plugins - before;
  assert.equal(mutationReads, 0);

  const draft = await rsiApi(editor, protocols.session, 'session', 'workspace-conversation', 1, 'mutation',
    {workspace_id:id, fresh:'retained-notes', agent_preset_id:null});
  assert.equal(draft.status, 200, draft.rawText);
  const removed = await rsiApi(editor, protocols.workspace, 'workspace', 'delete', 7, 'mutation', {id});
  assert.equal(removed.status, 200, removed.rawText);
  assert.equal(removed.body, true);
  for (const page of [editor,viewer]) await heading(page).waitFor({state:'detached'});
  for (const reads of [editorReads, viewerReads]) {
    assert.equal(reads.subscriptions, 1);
    assert.equal(reads.inventory, 0);
  }
  await editor.reload();
  await waitForWorkbench(editor);
  await editor.locator('[data-action="search-history"]').click();
  await editor.locator('search.rsi-history-search [data-session-id="retained-notes"]').click();
  await editor.locator('.rsi-session-item[data-session-id="retained-notes"][aria-current="page"]').waitFor();
  await editor.locator('[data-action="open-plugins"]').click();
  const priorReads = editorReads.plugins;
  await editor.locator('[data-plugin-tab="workspace"]').click();
  const workspace = editor.locator('[data-section="workspace-plugins"]');
  await workspace.getByText('Select a local workspace to view its plugins.', {exact:true}).waitFor();
  assert.equal(await workspace.locator('[data-action="rescan-workspace-plugins"]').count(), 0);
  assert.equal(editorReads.plugins, priorReads);
  assert.equal(service.provider.requests.length, 0);
  await writeBrowserResult(join(report,'result.json'), browser, {platform:process.platform, devices:2, observed:['approval_required','approved','disabled','enabled','disabled'], mutation_list_reads:mutationReads,
    management_list_reads:before, focus_restored:true, retired_action_ignored:true,
    unregistered_list_reads:editorReads.plugins - priorReads,
    provider_requests:0});
} finally {
  try { await browser?.close(); }
  finally { try { await service?.close(); } finally { await closePaired(); } }
}
