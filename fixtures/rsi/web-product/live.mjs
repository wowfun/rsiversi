import {closePaired} from './paired-env.mjs';
import { openSidebarSettings, chooseConversationAction, selectBlankWorkspace, connectWithDeviceReceipt, fixtureDefaultWorkspace, launchBrowserOptions, protocols, rsiApi} from './workbench-browser.mjs';
// Explicit opt-in only: no key is read by the deterministic suite.
import assert from 'node:assert/strict';
import {readFile,writeFile,mkdir,readdir,lstat} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {chromium,firefox} from 'playwright';
import {startService, waitUntil} from './service.mjs';
import {liveLimits,readDeepseekKey} from './live-limits.mjs';
import {observeModelSocket} from './model-stream-probe.mjs';

const envPath=process.env.RSI_LIVE_ENV_FILE, report=process.env.RSI_WEB_REPORT;
if(!envPath || !report || !process.env.RSI_WEB_ASSETS || !process.env.RSI_LIVE_MODEL) throw new Error('Set explicit RSI_LIVE_ENV_FILE, RSI_LIVE_MODEL, RSI_WEB_REPORT and RSI_WEB_ASSETS');
const limits=liveLimits();
const key=await readDeepseekKey(envPath);
await mkdir(report,{recursive:true});
const binary=process.env.RSI_WEB_BINARY;
const browserName=process.env.RSI_WEB_BROWSER??'chromium';
assert(['chromium','firefox'].includes(browserName),'Unknown live browser');
const browser=await ({chromium,firefox})[browserName].launch(launchBrowserOptions());let service,page;
const errors=[],networkFailures=[];let omittedNetworkFailures=0;const started=Date.now();
const modelStream = {pages:0, records:0, text_records:0, fact_heads:0};
const startup = {calls:0, settings_detail_reads:0};
try {
  service=await startService({binary,assets:process.env.RSI_WEB_ASSETS,report,deepseekKey:key,networkProxy:process.env.RSI_LIVE_PROXY,configure:async({config})=>{
    await writeFile(join(config,'settings.json'),JSON.stringify({'rsi.agent':{output_budgets:[{model:{deployment:'live-deepseek',model:process.env.RSI_LIVE_MODEL},max_output_tokens:limits.default_output_reserve_tokens}]}}));
    await writeFile(join(config,'host-profiles/fixture/host.profile.toml'),'format = 1\n');
  }});
  const context=await browser.newContext({ignoreHTTPSErrors:true,locale:'en',viewport:{width:1440,height:980}});
  page=await context.newPage();page.on('pageerror',error=>errors.push(error.message));
  let settingsOpened = false;
  const observeStartup = path => {
    if (settingsOpened || !path.startsWith('/api/v2/')) return;
    startup.calls++;
    if (/\/(?:providers\/read|provider-credentials\/status|configuration\/plugins)\//.test(path)) startup.settings_detail_reads++;
  };
  page.on('request', request => observeStartup(new URL(request.url()).pathname));
  page.on('websocket', socket => {
    const probe = observeModelSocket(modelStream, observeStartup);
    socket.on('framesent', probe.sent);
    socket.on('framereceived', frame => {
      try { probe.received(frame); } catch (error) { errors.push(error.message); }
    });
  });
  page.on('requestfailed',request=>{
    if(networkFailures.length===64){omittedNetworkFailures++;return;}
    networkFailures.push({method:request.method().slice(0,32),path:new URL(request.url()).pathname.slice(0,2048),error:request.failure()?.errorText?.slice(0,1024),elapsed_ms:Date.now()-started});
  });
  await connectWithDeviceReceipt(page, service.origin, service.register('isolated live GUI'));
  await fixtureDefaultWorkspace(page, service.home);
  async function pickWorkspaceDirectory(picker, targetDir) {
    await picker.waitFor({state:'visible'});
    await picker.locator('.rsi-dir-edit-zone:not([disabled])').click();
    const pathInput = picker.locator('input[name="directory"]');
    await pathInput.fill(targetDir);
    await pathInput.press('Enter');
    await pathInput.waitFor({state:'detached'});
    await picker.locator('.rsi-dir-footer-action.rsi-btn-primary:not([disabled])').click();
    await picker.waitFor({state:'detached'});
  }
  const workspaceTools = page.getByRole('button', {name:'Workspace Inspector', exact:true});
  await workspaceTools.click();
  await page.locator('#rsi-inspector .rsi-inspector-start [data-guide="files"]').waitFor();
  await page.screenshot({path:join(report,'live-workspace-tools.png')});
  await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
  assert.equal(await workspaceTools.evaluate(button => button === document.activeElement), true);
  await page.locator('[data-action="add-workspace"]').click();
  const picker = page.locator('dialog.rsi-workspace-picker');
  await pickWorkspaceDirectory(picker, service.workspace);
  settingsOpened = true;
  assert(startup.calls > 0);
  assert.equal(startup.settings_detail_reads, 0);
  const blankWorkspace = page.getByRole('button', {name:/^Choose workspace · /});
  const firstWorkspace = await blankWorkspace.getAttribute('value');
  const input=page.locator('[data-composer-input]');
  await input.fill('Unsent workspace note');
  const secondDirectory = join(service.workspace, 'second-workspace');
  await mkdir(secondDirectory);
  await blankWorkspace.click();
  await page.locator('.rsi-workspace-menu').getByRole('button', {name:'Add workspace'}).click();
  await pickWorkspaceDirectory(picker, secondDirectory);
  assert.notEqual(await blankWorkspace.getAttribute('value'), firstWorkspace);
  assert.equal(await input.evaluate(field => field.value), '');
  await selectBlankWorkspace(page, firstWorkspace);
  assert.equal(await input.evaluate(field => field.value), 'Unsent workspace note');
  await page.screenshot({path:join(report,'live-blank-workspace.png')});
  await input.fill('');
  await openSidebarSettings(page);
  await page.locator('[data-settings-tab="models"]').click();
  const advancedToggle = page.locator('section[aria-label="Advanced settings"] button.rsi-models-fold-toggle');
  if ((await advancedToggle.getAttribute('aria-expanded')) === 'false') {
    await advancedToggle.click();
  }
  await page.locator('#rsi-prov-family').selectOption('deepseek');
  await page.locator('#rsi-prov-deployment').fill('live-deepseek');
  await page.locator('#rsi-prov-endpoint').fill('https://api.deepseek.com');
  await page.locator('#rsi-prov-protocol').selectOption('chat-completions');
  const removeExtraRow = page.locator('[data-action="remove-model-row-1"]');
  if (await removeExtraRow.count()) await removeExtraRow.click();
  const toggleRow0 = page.locator('[data-action="toggle-model-row-0"]');
  if ((await toggleRow0.getAttribute('aria-expanded')) === 'false') {
    await toggleRow0.click();
  }
  await page.locator('#rsi-model-id-0').fill(process.env.RSI_LIVE_MODEL);
  await page.locator('#rsi-model-ctx-0').fill(String(limits.context_window_tokens));
  await page.locator('#rsi-model-out-0').fill(String(limits.max_output_reserve_tokens));
  await page.locator('[data-action="save-provider"]').click();
  await page.waitForFunction(model => {
    const select = document.querySelector('select[data-setting="default-model"]');
    return select?.value === `live-deepseek / ${model}` && !select.disabled;
  }, process.env.RSI_LIVE_MODEL);
  await page.locator('[data-action="close-settings"]').click();
  await page.locator('[data-action="new-session"]').click();
  await page.locator('.rsi-session-item.is-active').waitFor();
  await input.fill('This is an isolated GUI integration test. Use the available shell tool to write exactly 12 UTF-8 bytes: "rsi-live-ok" followed by one LF newline to milestone.txt in the current workspace, then read that file back and print its contents as plain text in the shell output. Do not modify any other file. Reply LIVE_GUI_VERIFIED only after the tool has read the file successfully.');
  await page.locator('[data-action="send-prompt"]').click();
  const followUp = "Keep the filename and the final confirmation exactly as requested.";
  await page.locator('.rsi-entry-user[data-turn-id]').first().waitFor();
  await input.fill(followUp);
  await page.getByRole('button', {name:'Steer current turn', exact:true}).click();
  const deadline=Date.now()+420000;let approvals=0;
  while(Date.now()<deadline) {
    assert(await page.locator('.rsi-workbench').isVisible(), 'Live browser connection was lost');
    const review = page.locator('[data-action="approve-tool"]').first();
    if (await review.isVisible()) { await review.click(); approvals++; }
    const finished = await page.locator('.rsi-entry-assistant').allTextContents();
    if (finished.some(text => text.includes('LIVE_GUI_VERIFIED')) &&
        await page.locator('[data-action="stop-turn"]').isHidden()) break;
    const error = page.locator('.rsi-error-banner');
    if (await error.isVisible()) throw new Error(await error.innerText());
    await page.waitForTimeout(150);
  }
  const transcript = await page.locator('.rsi-transcript').innerText();
  assert((await page.locator('.rsi-entry-assistant').allTextContents()).some(text => text.includes('LIVE_GUI_VERIFIED')), 'Live assistant did not confirm completion');
  const file=join(service.workspace,'milestone.txt');assert((await lstat(file)).isFile());
  const bytes=await readFile(file);assert.equal(bytes.toString(),'rsi-live-ok\n');
  assert.equal(service.provider.requests.length,0,'live scenario must not use the fixture provider');
  assert(modelStream.fact_heads > 0, 'Expected an accepted Fact head on the live conversation subscription');
  assert(modelStream.text_records > 0, 'Expected packed text records on the live conversation subscription');
  const referencePath = 'references/cost-$&-账单.txt';
  const referenceDir = join(service.workspace, 'references');
  await mkdir(referenceDir);
  await writeFile(join(referenceDir, '.gitignore'), 'cost-*.txt\n!cost-$&-账单.txt\n');
  await writeFile(join(referenceDir, 'cost-hidden.txt'), 'ignored fixture');
  await writeFile(join(service.workspace, referencePath), 'reference fixture');
  await input.fill('Review @cost');
  await page.getByRole('option', {name:'@' + referencePath, exact:true, selected:true}).waitFor();
  assert.equal(await page.getByRole('option', {name:'@references/cost-hidden.txt', exact:true}).count(), 0);
  await page.screenshot({path:join(report,'live-file-reference.png')});
  await input.press('Tab');
  const completedReference = await input.evaluate(field => field.value);
  assert.equal(completedReference, 'Review @' + referencePath + ' ');
  await input.fill('');
  await page.waitForFunction(()=>document.querySelectorAll('.rsi-session-item').length===1);
  const promptTitle = await (await page.waitForFunction(() => {
    const title = document.querySelector('.rsi-session-item.is-active .rsi-session-title')?.textContent?.trim();
    return title && !title.startsWith("This is an isolated GUI") && title !== "New Session" && title;
  },null,{timeout:65000})).jsonValue();
  assert(promptTitle.length <= 256 && !promptTitle.includes("\n"));
  await page.getByRole('heading', {level:1,name:promptTitle,exact:true}).waitFor();
  const answer = page.locator('.rsi-entry-assistant').filter({hasText:'LIVE_GUI_VERIFIED'}).last();
  const sessionId = await page.locator('.rsi-session-item').getAttribute('data-session-id');
  const history = await rsiApi(page, protocols.session, 'session', 'history', 11, 'read',
    {target:sessionId, input: {before:null, limit:128}});
  assert.equal(history.status, 200);
  const target = history.body.target;
  assert.equal(target, sessionId);
  const humanClaims = history.body.body.facts.map(f => ({seq:f.seq, body:f.body ?? f}))
    .filter(({body}) => body.type === 'input_message_claimed' && body.source?.type === 'human');
  assert.equal(humanClaims.length, 2);
  assert.equal(humanClaims[1].body.turn_id, humanClaims[0].body.turn_id);
  assert.notEqual(humanClaims[1].body.source.message_id, humanClaims[0].body.source.message_id);
  for (const {seq, body} of humanClaims) {
    const row = page.locator(`[data-entry-id="user-${seq}"] .rsi-entry-body`);
    assert.equal(await row.textContent(), body.content.map(block => block.text).join('\n'));
  }
  assert.equal(await page.locator('.rsi-entry-user').count(), 2);
  assert.equal(humanClaims[1].body.content[0].text, followUp);
  await writeFile(join(report,'human-claims.json'),JSON.stringify(humanClaims.map(({seq,body}) =>
    ({seq,turn:body.turn_id,message:body.source.message_id})),null,2));
  const answerId = await answer.getAttribute('data-entry-id');
  const fact = history.body.body.facts.find(f => {
    const body = f.body ?? f;
    return body.type === 'model_attempt_settled' && body.turn_id === humanClaims[0].body.turn_id &&
      `assistant-${body.turn_id}/${body.effect_id}` === answerId;
  });
  assert(fact, 'Selected answer must have a durable fact');
  await answer.getByRole('button', {name:'Helpful',exact:true}).click();
  const feedbackDialog = page.locator('dialog.rsi-feedback');
  await feedbackDialog.locator('button[value="task-result"]').click();
  const feedbackNote = '  Verified the file contents.  ';
  await feedbackDialog.getByRole('textbox').fill(feedbackNote);
  await feedbackDialog.locator('button[type="submit"]').click();
  await feedbackDialog.waitFor({state:'detached'});
  let feedback;
  await waitUntil(async () => {
    const read = await rsiApi(page, protocols.session, 'session', 'message-feedback', 1, 'read',
      {target, input:fact.seq});
    assert.equal(read.status, 200);
    feedback = read.body?.body ?? read.body;
    return feedback?.value?.rating === 'positive';
  }, 'durable positive answer feedback', 5000);
  assert.deepEqual(feedback.value, {rating:'positive', category:'task-result', note:feedbackNote});
  assert.equal(await answer.getByRole('button', {name:'Helpful',exact:true}).getAttribute('aria-pressed'), 'true');
  await writeFile(join(report,'message-feedback.json'),JSON.stringify({message_seq:fact.seq, feedback}, null, 2));
  await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
  await page.screenshot({path:join(report,'live-conversation.png'),fullPage:true});
  const userBody = await page.locator('.rsi-entry-user .rsi-entry-body').last().elementHandle();
  await page.getByRole('tab', {name:'Chat', selected:true}).press('ArrowRight');
  const trajectory = page.getByRole('tab', {name:'Trajectory', selected:true});
  assert(await trajectory.evaluate(el => el === document.activeElement));
  await page.getByRole('tabpanel', {name:'Trajectory'}).waitFor();
  await page.locator('.rsi-entry-request').first().waitFor();
  assert(!await userBody.evaluate(el => el.isConnected), 'Chat rows must be detached while reading the ledger');
  for (const role of ['user', 'assistant']) {
    const article = page.locator('.rsi-entry-' + role).last();
    const toggle = article.locator('.rsi-record-toggle');
    const body = article.locator('.rsi-entry-body');
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
    assert(await body.isHidden());
    await toggle.press('Enter');
    assert(await body.isVisible());
    await toggle.press('Space');
    assert(await body.isHidden());
  }
  const requests = page.locator('.rsi-entry-request');
  const request = requests.last();
  const openRequest = request.locator('.rsi-record-toggle');
  await openRequest.click();
  const requestMetrics = await request.locator('.rsi-request-metrics').innerText();
  assert.match(requestMetrics, /Time to first token/);
  assert.match(requestMetrics, /[\d.]+ tokens\/s/);
  assert(requestMetrics.includes(process.env.RSI_LIVE_MODEL));
  await writeFile(join(report, 'request-metrics.txt'),requestMetrics);
  await page.screenshot({path:join(report,'live-trajectory-request.png')});
  const toolsDiff = request.locator('[data-section=toolDiff]');
  await toolsDiff.locator('summary').click();
  await page.waitForFunction(()=>document.querySelector('[data-section=toolDiff] div')?.textContent &&
    !document.querySelector('[data-section=toolDiff] div').textContent.includes('Loading'));
  const comparison = await toolsDiff.locator('div').innerText();
  assert.doesNotMatch(comparison,/unavailable|could not|failed/i);
  const system = request.locator('[data-section=systemPrompt]');
  await system.locator('summary').click();
  await system.locator('pre').waitFor({timeout:5000});
  assert((await system.locator('pre').textContent()).length > 0);
  await openRequest.click();
  await page.screenshot({path:join(report,'live-trajectory-records.png')});
  await page.setViewportSize({width:390,height:844});
  await page.screenshot({path:join(report,'live-trajectory-records-mobile.png')});
  const results = page.locator('.rsi-tool-result');
  const tools = await results.evaluateAll(rows => rows.map(row => row.dataset.toolName));
  assert(tools.length > 0, 'Trajectory must contain a completed tool invocation');
  const trajectoryFilter = page.getByRole('searchbox', {name:'Filter trajectory records'});
  await trajectoryFilter.fill('missing-trajectory-proof-9cd2');
  assert(await page.getByRole('status').filter({hasText:'No matching records'}).isVisible());
  await trajectoryFilter.fill(tools[0]);
  assert(await results.locator('summary').first().isVisible());
  assert.equal(await page.locator('.rsi-tool-result[open]').count(), 0);
  await page.screenshot({path:join(report,'live-trajectory-filter-mobile.png')});
  await page.setViewportSize({width:1440,height:980});
  await trajectoryFilter.fill('');
  for (const result of await results.all()) await result.locator('summary').click();
  await page.waitForFunction(() => [...document.querySelectorAll(".rsi-tool-result[open] pre")]
    .some(result => result.textContent.includes("rsi-live-ok")), null, {timeout:5000});
  const output = (await results.locator('pre').allTextContents()).join('\n');
  assert.match(output, /rsi-live-ok/, 'Completed tool evidence must include the file contents');
  await page.screenshot({path:join(report,'live-trajectory.png'),fullPage:true});
  // Seed the spreadsheet with bytes actually read back from the live tool.
  await writeFile(join(service.workspace,'milestone.csv'), 'File,Result\nmilestone.txt,' + bytes.toString().trimEnd());
  await chooseConversationAction(page, '[data-dock-tab="files"]');
  const fileButton = page.getByRole('button', {name:'milestone.txt',exact:true});
  await fileButton.click({timeout:10000});
  const preview = page.locator('.rsi-dock-host:not([hidden]) .rsi-file-preview');
  const filePreview = await preview.locator('.rsi-inline-preview pre').textContent({timeout:10000});
  assert.equal(filePreview, bytes.toString());
  const divider = page.getByRole('separator', {name:'Resize inspector'});
  await divider.press('End');
  await preview.getByRole('button', {name:'File navigator'}).click();
  assert.equal(await fileButton.getAttribute('aria-current'), 'true');
  const navigatorBounds = await preview.getByRole('navigation').boundingBox();
  const viewerBounds = await preview.locator('.rsi-inline-preview').boundingBox();
  assert(viewerBounds && navigatorBounds && viewerBounds.x + viewerBounds.width <= navigatorBounds.x);
  await page.screenshot({path:join(report,'live-file.png'),fullPage:true});
  await preview.getByRole('button', {name:'Close file preview'}).click();
  assert.equal(await fileButton.evaluate(el => document.activeElement === el), true);
  await writeFile(join(report, 'file-navigator.json'), JSON.stringify({
    file:'milestone.txt', viewer:viewerBounds, navigator:navigatorBounds, focus_restored:true,
  }, null, 2));
  await page.getByRole('button', {name:'milestone.csv', exact:true}).click();
  const grid = preview.locator('.rsi-inline-preview').getByRole('grid', {name:'CSV'});
  await grid.getByRole('gridcell', {name:'rsi-live-ok', exact:true}).click();
  const spreadsheetCell = await preview.locator('.rsi-inline-preview output').innerText();
  assert.equal(spreadsheetCell, 'rsi-live-ok');
  await page.screenshot({path:join(report,'live-sheet.png'),fullPage:true});
  await preview.getByRole('button', {name:'Close file preview'}).click();
  await chooseConversationAction(page, '[data-dock-tab="files"]');
  await chooseConversationAction(page, '[data-dock-tab="tasks"]');
  await page.getByText('No background jobs in this conversation').waitFor();
  const jobs = page.locator('[data-section="background-jobs"][aria-busy="false"]');
  await jobs.waitFor({state:'attached'});
  assert.equal(await jobs.isHidden(), true, 'The Host acknowledged an empty background job roster');
  await page.screenshot({path:join(report,'live-task-catalog.png')});
  await page.locator('#rsi-inspector [data-action="close-inspector"]').click();
  await page.getByRole('button', {name:'Automation tasks', exact:true}).click();
  await page.getByRole('main',{name:'Automation tasks'}).getByText('No active automation tasks').waitFor();
  await page.screenshot({path:join(report,'live-schedule-workspace.png')});
  await page.locator('[data-action="close-schedules"]').click();
  await page.locator('[data-action="search-history"]').click();
  const search = page.locator('search.rsi-history-search');
  const query = search.getByRole('searchbox');
  const navigation = await rsiApi(page, protocols.navigation, 'navigation', 'query', 6, 'read', {
    filter:{archived:false, workspace:{kind:'all'}, query:promptTitle}, after:null,
  });
  assert.equal(navigation.status,200,navigation.rawText);
  assert(navigation.body.entries.some(entry => entry.session === target && entry.metadata.title === promptTitle));
  const order = await rsiApi(page, protocols.navigation, 'navigation', 'order_seed', 4, 'read', {kind:'all'});
  assert.equal(order.status, 200);
  assert.equal(order.body.membership.kind, 'available');
  const member = order.body.membership.members.find(row => row.session === target);
  assert(member && order.body.membership.groups[member.group].coordinates.path === navigation.body.entries[0].path);
  const pinnedTitle = 'Release verification notes';
  const pin = await rsiApi(page, protocols.navigation, 'navigation', 'replace', 4, 'mutation', {
    session:target, expected_revision:navigation.body.metadata_revision,
    metadata:{title:pinnedTitle, archived:false, pinned:true},
  });
  assert.equal(pin.status,200,pin.rawText);
  const identitySuffix = target.slice(-10);
  await query.fill(identitySuffix);
  const savedConversation = search.locator('[data-history="recent"] button[data-session-id]').filter({hasText:pinnedTitle});
  await savedConversation.waitFor({timeout:10000});
  assert.equal(await savedConversation.getAttribute('data-session-id'), target);
  const conversationHeading = page.getByRole('heading', {level:1, name:pinnedTitle, exact:true});
  await conversationHeading.waitFor();
  await page.screenshot({path:join(report,'live-saved-conversation.png')});
  await query.fill(pinnedTitle);
  assert.deepEqual(await search.locator('[data-history="recent"] button[data-session-id]').allTextContents(), [pinnedTitle]);
  await query.fill('milestone');
  await query.press('Enter');
  const indexed = search.locator('[data-history="messages"] p').filter({hasText:/milestone/i});
  const indexMore = search.locator('[data-action="index-history"]');
  const searchDeadline = Date.now() + 30_000;
  while (Date.now() < searchDeadline) {
    await search.locator('form:not([aria-busy])').waitFor();
    if (await indexed.count() || !await indexMore.isVisible()) break;
    await indexMore.click();
  }
  const historyMatches = await indexed.count();
  if (!historyMatches) throw new Error('Saved message search failed: ' + await search.locator('[role="status"]').textContent());
  await page.screenshot({path:join(report,'live-history.png'),fullPage:true});
  await query.press('Escape');
  await search.waitFor({state:'detached'});
  const selected = page.locator('.rsi-session-item[aria-current="page"]');
  await selected.getByText(pinnedTitle, {exact:true}).waitFor();
  assert.equal(await selected.getAttribute('data-session-id'), target);
  await page.locator(`[data-pin-session="${target}"].is-pinned`).waitFor({state:'attached'});
  const originalViewport = page.viewportSize();
  await page.setViewportSize({width:390,height:844});
  await conversationHeading.waitFor();
  const headingBox = await conversationHeading.boundingBox();
  assert(headingBox && headingBox.x >= 0 && headingBox.x + headingBox.width <= 390);
  await page.waitForFunction(heading => {
    const box = heading.getBoundingClientRect();
    return heading.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
  }, await conversationHeading.elementHandle(), {timeout:5000});
  await page.screenshot({path:join(report,'live-conversation-heading-mobile.png')});
  const conversationActions = page.getByRole('button', {name:'More conversation actions', exact:true});
  await conversationActions.click();
  const actionList = page.locator('.rsi-topbar :popover-open');
  const exportJson = actionList.locator('[data-action="export-json"]');
  assert(await exportJson.isVisible());
  assert(await exportJson.evaluate(button => {
    const box = button.getBoundingClientRect();
    return button.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
  }));
  await page.screenshot({path:join(report,'live-conversation-actions-mobile.png')});
  await page.keyboard.press('Escape');
  assert(await conversationActions.evaluate(button => button === document.activeElement));
  const compactInspector = page.getByRole('button', {name:'Workspace Inspector', exact:true});
  await compactInspector.click();
  const compactClose = page.locator('#rsi-inspector [data-action="close-inspector"]');
  assert(await compactClose.evaluate(button => button === document.activeElement));
  await compactClose.press('Enter');
  assert(await compactInspector.evaluate(button => button === document.activeElement));
  await page.setViewportSize(originalViewport);
  await page.locator('[data-action="open-plugins"]').click();
  await page.locator('#rsi-plugins-installed summary').filter({hasText:'Host plugin status'}).click();
  const inventory = page.locator('[data-section="host-plugins"]');
  await inventory.waitFor({timeout:10000});
  const historyPlugin = inventory.locator('.rsi-card-header').filter({hasText:'rsi.history.api'});
  const nextPage = inventory.getByRole('button', {name:/^(Next page|下一页)$/});
  while (!await historyPlugin.count() && await nextPage.count()) {
    const previous = await inventory.getAttribute('data-offset');
    await nextPage.click();
    await page.locator(`[data-section="host-plugins"][data-offset]:not([data-offset="${previous}"])`).waitFor({timeout:10000});
  }
  await historyPlugin.first().scrollIntoViewIfNeeded({timeout:5000});
  const historyInstance = await historyPlugin.first().innerText();
  await page.screenshot({path:join(report,'live-host-plugins.png'),fullPage:true});
  await page.locator('[data-plugin-tab="profile"]').click();
  const profilePanel = page.locator('#rsi-plugins-profile');
  const profileSelect = profilePanel.getByRole('combobox');
  await profileSelect.selectOption('fixture');
  await profilePanel.locator('fieldset [role="status"]').waitFor({state:'hidden'});
  const selectedProfile = await profileSelect.inputValue();
  assert.equal(selectedProfile, 'fixture');
  const referencesLeaf = profilePanel.locator('[data-leaf="agent-references"]');
  await referencesLeaf.waitFor();
  assert(await referencesLeaf.isChecked());
  assert(await referencesLeaf.isDisabled(), 'No profile write grant was issued to this device');
  const catalogLeaves = profilePanel.getByRole('checkbox');
  const firstLeafPage = await catalogLeaves.count();
  const moreLeaves = profilePanel.getByRole('button', {name:'More leaves'});
  if (await moreLeaves.isVisible()) {
    await moreLeaves.click();
    await catalogLeaves.nth(firstLeafPage).waitFor({state:'attached'});
  }
  const visibleLeaves = await catalogLeaves.count();
  await page.screenshot({path:join(report,'live-host-profile.png'),fullPage:true});
  await page.locator('[data-action="close-plugins"]').click();
  await writeFile(join(report,'settings.json'),JSON.stringify({startup,host_history_plugin:historyInstance,selected_profile:selectedProfile,first_leaf_page:firstLeafPage,loaded_leaves:visibleLeaves},null,2));
  await writeFile(join(report,'transcript.txt'),transcript);
  assert(await page.locator('.rsi-error-banner').isHidden());
  await page.reload();
  const sidebarPin = page.getByRole('button',{name:pinnedTitle,exact:true});
  await sidebarPin.waitFor();
  assert.equal(await sidebarPin.getAttribute('data-session-id'),target);
  await page.screenshot({path:join(report,'live-sidebar-pin.png')});
  await sidebarPin.click();
  await page.getByRole('tab',{name:'Trajectory'}).click();
  await openRequest.click();
  assert.equal(await request.locator('.rsi-request-metrics').innerText(), requestMetrics,
    'Cold history must recover the same model, timing and usage as the live attempt');
  await page.getByRole('tab',{name:'Chat'}).click();
  await page.locator('[data-action="footer-menu"]').click();
  await page.locator('[data-action="logout"]').click();await page.locator('#receipt').waitFor({state:'visible'});assert.deepEqual(errors,[]);
  await writeFile(join(report,'result.json'),JSON.stringify({ok:true,browser:browserName,version:browser.version(),model:process.env.RSI_LIVE_MODEL,limits,protocol:'chat-completions',elapsed_ms:Date.now()-started,approvals,tools,model_stream:modelStream,generated_title:promptTitle,saved_conversation_search:true,sidebar_pin:pinnedTitle,history_matches:historyMatches,file_reference:completedReference,file_bytes:bytes.length,file_text:bytes.toString(),file_preview:filePreview,spreadsheet_cell:spreadsheetCell,mock_requests:0,clean_sign_out:true},null,2));
} catch(error) {
  if(page) {await page.screenshot({path:join(report,'failure.png'),fullPage:true}).catch(()=>{});await writeFile(join(report,'failure.txt'),String(error).replaceAll(key,'[REDACTED]'));await writeFile(join(report,'failure-network.json'),JSON.stringify({errors,networkFailures,omittedNetworkFailures},null,2).replaceAll(key,'[REDACTED]'));}
  throw new Error(String(error).replaceAll(key,'[REDACTED]'));
} finally {
  try { await browser.close(); } finally { try { await service?.close(); } finally { await closePaired(); } }
  for(const name of await readdir(report)) if(/\.(json|log|txt)$/.test(name)) {
    const path=join(report,name),text=await readFile(path,'utf8');
    if(text.includes(key)) {await writeFile(path,text.replaceAll(key,'[REDACTED]'));throw new Error('Live evidence contained a credential and was redacted');}
  }
}
