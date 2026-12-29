import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import { checkSettingsSwitch, openSidebarSettings,connectWithDeviceReceipt, fixtureDefaultWorkspace, launchWorkbenchBrowser, writeBrowserResult, protocols, rsiApi} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to the output directory');
await mkdir(report, {recursive:true});

async function openAdvanced(page, locale = 'en') {
  const toggle = page.locator('[data-section="provider-editor"] .rsi-models-fold-toggle', {
    hasText: locale === 'zh-CN' ? '高级设置' : 'Advanced settings',
  });
  if (await toggle.getAttribute('aria-expanded') !== 'true') {
    await toggle.click();
  }
  return toggle;
}

async function openRow(page, idx) {
  const btn = page.locator(`[data-action="toggle-model-row-${idx}"]`);
  if (await btn.getAttribute('aria-expanded') !== 'true') {
    await btn.click();
  }
}

async function openCustomAdd(page) {
  const addBtn = page.locator('[data-action="add-provider"]');
  if (await addBtn.isVisible()) await addBtn.click();
  await page.locator('[data-action="add-custom-route"]').click();
}

let service, browser;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report});
  browser = await launchWorkbenchBrowser();
  async function device(receipt, locale) {
    const context = await browser.newContext({locale,ignoreHTTPSErrors:true,viewport:{width:1120,height:850}});
    const page = await context.newPage();
    await connectWithDeviceReceipt(page, service.origin, receipt);
    return page;
  }
  const first = await device(service.register('first provider editor'),'en');
  const second = await device(service.register('second provider editor'),'zh-CN');
  const read = () => rsiApi(first, protocols.configuration, 'providers', 'read', 1, 'read', {});
  const initial = await read();
  assert.equal(initial.status, 200);
  const definition = {provider:'deepseek',config:{
    deployment:'collaboration', endpoint:'https://initial.invalid',protocol:'chat-completions',
    credential:{owner:'rsi.ai.provider.deepseek',slot:'provider-edit-test'},
    language_models:{'deepseek-flash':{context_window_tokens:128000,default_output_reserve_tokens:4096,max_output_reserve_tokens:8192}},
    reasoning_efforts:{'deepseek-flash':{supported:[]}},
    image_input:{'deepseek-flash':false},
    default_output_tokens:{'deepseek-flash':2048},
  }};
  const seeded = await rsiApi(first,protocols.configuration,'providers','replace',1,'mutation',{
    expected_revision:initial.body.desired_revision, deployments:[definition],
  });
  assert.equal(seeded.status, 200, seeded.rawText);
  for (const [page, locale] of [[first,'en'],[second,'zh-CN']]) {
    await openSidebarSettings(page);
    await page.locator('[data-settings-tab="models"]').click();
    await page.locator('[data-action="edit-provider-collaboration"]').click();
    await openAdvanced(page, locale);
  }
  const protocol = first.locator('#rsi-prov-protocol');
  assert.equal(await protocol.inputValue(),'chat-completions');
  assert.equal(await protocol.locator('option:checked').innerText(),'Chat Completions');
  await protocol.selectOption('responses');
  assert(await first.getByRole('combobox',{name:'Wire protocol · /responses',exact:true}).isVisible());
  await protocol.selectOption('chat-completions');
  assert(await first.getByRole('combobox',{name:'Wire protocol · /chat/completions',exact:true}).isVisible());
  await first.locator('[data-action="save-provider"]').click();
  await first.locator('[data-section="provider-editor"]').waitFor({state:'hidden'});
  assert.deepEqual((await read()).body, seeded.body, 'reverting the draft must not republish the provider');
  const edit = first.locator('[data-action="edit-provider-collaboration"]');
  assert(await edit.evaluate(button => button.matches(':focus')));
  await edit.click();
  await openAdvanced(first);
  const name = first.getByRole('textbox',{name:'Key name',exact:true});
  const secret = first.locator('#rsi-prov-secret');
  const clear = first.locator('[data-action="unset-credential"]');
  const fixtureKey = 'isolated-provider-fixture';
  const readKeys = async page => {
    const {status, body, rawText} = await rsiApi(page,protocols.configuration,'provider-credentials','status',3,'read',
      ['provider-edit-test','other'].map(slot => ({provider:'deepseek',slot})));
    assert.equal(status,200);
    assert(!rawText.includes(fixtureKey));
    return body.map(s => s.availability.kind);
  };
  assert.equal(await name.inputValue(),'provider-edit-test');
  await name.fill('  other  ');
  await name.press('Tab');
  await first.locator('[data-section="provider-editor"] .rsi-models-hint').filter({hasText:'other'}).waitFor();
  assert.equal(await name.inputValue(),'other');
  // Store credential through the Host API and verify unauthorized reader cannot write credentials.
  const storeRes = await rsiApi(first, protocols.configuration, 'provider-credentials', 'set', 3,
    'mutation', {provider:'deepseek', slot:'other', secret:fixtureKey});
  assert.equal(storeRes.status, 200);
  const reader = await device(service.register('status reader',{configuration:false}),'en');
  assert.deepEqual(await readKeys(reader),['missing','configured']);
  const denied = {};
  for (const [action,input] of [['set',{slot:'provider-edit-test',secret:fixtureKey}],['unset',{slot:'other'}]]) {
    const result = await rsiApi(reader, protocols.configuration, 'provider-credentials', action, 3,
      'mutation', {provider:'deepseek',...input});
    assert.equal(result.status,401);
    assert.equal(result.body.code,'unauthorized');
    denied[action] = result.status;
  }
  const refused = await rsiApi(reader,protocols.configuration,'providers','remove',1,'mutation',{
    expected_revision:seeded.body.desired_revision, deployment:'collaboration', remove_credential:true,
  });
  assert.equal(refused.status,401);
  assert.equal(refused.body.code,'unauthorized');
  denied.remove = refused.status;
  await reader.context().close();
  assert.deepEqual(await readKeys(first),['missing','configured']);
  // Verify masked read-only key display and staged clear on slot with stored key.
  await name.fill('provider-edit-test');
  await name.press('Tab');
  assert(await clear.isHidden());
  await name.fill('  other  ');
  await name.press('Tab');
  await clear.waitFor();
  await clear.click();
  await first.locator('[data-section="provider-editor"] .rsi-models-notice').filter({hasText:'Apply to clear'}).waitFor();
  // Clean up test credential on slot "other" and return editor slot to original.
  const unsetRes = await rsiApi(first, protocols.configuration, 'provider-credentials', 'unset', 3,
    'mutation', {provider:'deepseek', slot:'other'});
  assert.equal(unsetRes.status, 200);
  assert.deepEqual(await readKeys(first),['missing','missing']);
  await name.fill('provider-edit-test');
  await name.press('Tab');

  const savedKey = {provider:'deepseek',slot:'provider-edit-test',secret:fixtureKey};
  assert.equal((await rsiApi(first,protocols.configuration,'provider-credentials','set',3,'mutation',savedKey)).status,200);
  const removalDevice = service.register('provider removal');
  const remover = await device(removalDevice,'en');
  await openSidebarSettings(remover);
  await remover.locator('[data-settings-tab="models"]').click();
  await remover.locator('[data-deployment="collaboration"] .rsi-models-cred-dot.is-configured').waitFor();
  await remover.locator('[data-action="remove-provider-collaboration"]').click();
  await remover.locator('dialog.is-delete [id="rsi-models-delete-desc"]').filter({hasText:'stored API key'}).waitFor();

  const winner = 'https://second-editor.invalid';
  const older = 'https://first-editor.invalid';
  const modelId = 'vendor/' + 'm'.repeat(241) + ':v1@new';
  assert.equal(modelId.length, 255);
  await first.locator('#rsi-prov-endpoint').fill(older);
  await second.locator('#rsi-prov-endpoint').fill(winner);
  await second.locator('[data-action="add-model-row"]').click();
  await second.locator('#rsi-model-id-1').fill(modelId);
  await second.locator('[data-action="save-provider"]').click();
  await second.locator('[data-section="provider-editor"]').waitFor({state:'hidden'});
  const committed = (await read()).body;
  assert.equal(committed.deployments[0].config.endpoint, winner);
  assert(Object.hasOwn(committed.deployments[0].config.language_models, modelId));
  for (const field of ['reasoning_efforts','image_input','default_output_tokens']) {
    assert.deepEqual(committed.deployments[0].config[field],definition.config[field],field);
  }
  await second.locator('[data-setting="default-model"]').selectOption({label:'collaboration / '+modelId});
  await waitUntil(async () => {
    const snapshot = await rsiApi(second,protocols.settings,'settings','read',1,'read',{namespace:'rsi.agent'});
    const selected = snapshot.body.value.default_model;
    return selected?.deployment === 'collaboration' && selected.model === modelId;
  }, 'selected catalog model on the Host');
  const widths = [];
  for (const width of [1120,390]) {
    await second.setViewportSize({width,height:850});
    const panel = second.locator('.rsi-settings-panel');
    const dimensions = await panel.evaluate(el => ({visible:el.clientWidth, content:el.scrollWidth}));
    widths.push({width,...dimensions});
    await second.screenshot({path:join(report,`provider-list-${width}.png`)});
  }
  await writeFile(join(report,'provider-widths.json'),JSON.stringify(widths,null,2));
  for (const {width,visible,content} of widths) {
    assert(content <= visible,`provider settings at ${width}px needs ${content}px inside a ${visible}px panel`);
  }
  await second.locator('[data-action="edit-provider-collaboration"]').click();
  await openAdvanced(second, 'zh-CN');
  assert(await second.getByRole('combobox',{name:'提供商',exact:true}).isVisible());
  await openRow(second, 1);
  assert.equal(await second.getByRole('textbox',{name:'模型 ID 2',exact:true}).inputValue(),modelId);
  assert(await second.getByRole('button',{name:'删除模型 2',exact:true}).isVisible());
  assert.equal(await second.locator('.rsi-receipt-list > :first-child').innerText(),'已保存默认会话模型。');
  const protocolZh = second.getByRole('combobox',{name:'传输协议 · /chat/completions',exact:true});
  await protocolZh.evaluate(el => el.scrollIntoView({block:'center'}));
  await second.screenshot({path:join(report,'provider-protocol-390.png')});
  await second.getByRole('textbox',{name:'模型 ID 2',exact:true}).scrollIntoViewIfNeeded();
  await second.screenshot({path:join(report,'provider-model-editor-390.png')});
  assert(await second.locator('.rsi-settings-panel').evaluate(el => el.scrollWidth <= el.clientWidth));
  await second.locator('[data-settings-tab="general"]').click();
  await second.getByLabel('语言',{exact:true}).selectOption('en');
  await second.getByRole('tab',{name:'Models',exact:true}).click();
  assert.equal(await second.locator('.rsi-receipt-list > :first-child').innerText(),'Default conversation model saved.');
  await second.locator('[data-action="close-settings"]').click();
  const candidates = second.locator('.rsi-model-candidate');
  assert.equal(await candidates.count(),0);
  await second.locator('[data-action="model-options"]').click();
  await second.locator('[data-action="choose-model"]').click();
  const chosen = second.locator('.rsi-model-candidate[aria-selected=true]');
  assert.deepEqual(await chosen.evaluate(el => [el.dataset.deployment,el.dataset.model]),['collaboration',modelId]);
  await second.keyboard.press('Escape');
  await second.keyboard.press('Escape');
  await candidates.first().waitFor({state:'detached'});

  // Stale delete confirmation refuses on conflict against the newer revision without deleting;
  // stale editor save also refuses with a conflict alert and leaves committed settings intact.
  await remover.locator('[data-action="confirm-remove-collaboration"]').click();
  await remover.locator('dialog.is-delete [role="alert"]').waitFor();
  assert.deepEqual(await readKeys(first),['configured','missing'],'a stale confirmation must preserve the named key');
  const grants = JSON.parse(service.run(['run','devices','configuration','list']).stdout);
  const revoked = JSON.parse(service.run(['run','devices','configuration','revoke',removalDevice.id,grants.revision]).stdout);
  assert(!revoked.devices.includes(removalDevice.id));
  await remover.locator('[data-action="confirm-remove-collaboration"]').click();
  await remover.locator('dialog.is-delete').waitFor({state:'detached',timeout:5000});
  assert.equal(await remover.locator('.rsi-models-row-card[data-deployment]').count(),0);
  assert.deepEqual(await readKeys(first),['configured','missing']);
  await remover.context().close();
  await first.locator('[data-action="remove-provider-collaboration"]').click();
  const confirmation = first.locator('[data-action="confirm-remove-collaboration"]');
  await confirmation.waitFor({state:'visible'});
  await confirmation.click();
  const deleteAlert = first.locator('dialog.rsi-models-dialog.is-delete [role="alert"]');
  await deleteAlert.waitFor({state:'visible'});
  assert.deepEqual((await read()).body, committed, 'stale delete confirmation must not remove a newer provider revision');
  await first.keyboard.press('Escape');
  await confirmation.waitFor({state:'detached'});
  await first.locator('[data-action="save-provider"]').click();
  await first.waitForFunction(() => !document.querySelector('[data-section="provider-editor"]') ||
    document.querySelector('.rsi-settings-panel [role="alert"]'));
  const observed = (await read()).body;
  await first.screenshot({path:join(report,'after-stale-save.png')});
  await writeBrowserResult(join(report,'result.json'), browser, {
    platform:process.platform, opened:seeded.body.desired_revision,
    winner:committed.desired_revision,after:observed.desired_revision,endpoint:observed.deployments[0].config.endpoint,
    selected_model:modelId, independentNamedKey:true, redactedStatus:true, denied,
    draft_visible:await first.locator('#rsi-prov-endpoint').isVisible(), provider_requests:service.provider.requests.length,
  });
  assert.deepEqual(observed, committed, 'a refreshed older editor must leave the committed provider unchanged');
  assert.equal(await first.locator('#rsi-prov-endpoint').inputValue(), older);
  const error = first.getByRole('alert').filter({hasText:'Someone else changed these settings'});
  assert(await error.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return document.activeElement === el && el.contains(document.elementFromPoint(rect.x+rect.width/2, rect.y+rect.height/2));
  }));

  await second.setViewportSize({width:1120,height:850});
  await fixtureDefaultWorkspace(second, service.home);
  const newSession = async previous => {
    await second.locator('[data-action="new-session"]').click();
    const row = second.locator('.rsi-session-item.is-active');
    await row.waitFor();
    await second.waitForFunction(id => {
      const current = document.querySelector('.rsi-session-item.is-active')?.dataset.sessionId;
      return current && current !== id;
    }, previous);
    return row.getAttribute('data-session-id');
  };
  const sessionModel = async target => {
    const response = await rsiApi(second,protocols.session,'session','model-selection',1,'read',{target,input:null});
    assert.equal(response.status,200);
    const {revision,current_model} = response.body.body;
    return {revision,selection:current_model.selection};
  };
  const active = await newSession(null);
  const before = await sessionModel(active);
  assert.equal(before.selection.model.model,modelId);
  await openSidebarSettings(second);
  await second.locator('[data-settings-tab="models"]').click();
  await second.locator('[data-action="edit-provider-collaboration"]').click();
  const makeDefault = second.getByRole('checkbox',{name:'Set first model as default for new conversations'});
  await openRow(second, 0);
  const firstModel = await second.locator('#rsi-model-id-0').inputValue();
  assert.notEqual(firstModel, modelId);
  await makeDefault.check();
  await second.locator('[data-action="save-provider"]').click();
  await second.locator('[data-section="provider-editor"]').waitFor({state:'hidden'});
  const later = await sessionModel(active);
  assert.deepEqual(later,before,'a provider default must not issue a session command');
  await second.locator('[data-action="add-provider"]').click();
  assert(!(await makeDefault.isChecked()),'adding another provider preserves an established default');
  await makeDefault.check();
  await second.locator('#rsi-prov-family').selectOption('openai');
  assert(await makeDefault.isChecked());
  await second.locator('[data-action="close-settings"]').click();
  // Clicking New Session while on an active blank reuses that blank without creating a duplicate.
  await second.locator('[data-action="new-session"]').click();
  assert.equal(await second.locator('.rsi-session-item.is-active').getAttribute('data-session-id'), active);
  const freshId = 'sess_' + 'b'.repeat(32);
  const wsList = await rsiApi(second, protocols.workspace, 'workspace', 'list', 7, 'read', {after:null, limit:2});
  assert.equal(wsList.status, 200, wsList.rawText);
  const wsId = wsList.body.records[0].id;
  const created = await rsiApi(second, protocols.session, 'session', 'create', 12, 'mutation', {
    workspace_id: wsId, session_id: freshId, agent_preset_id: null,
  });
  assert.equal(created.status, 200, created.rawText);
  const next = await sessionModel(freshId);
  assert.deepEqual(next.selection.model,{deployment:'collaboration',model:firstModel});
  await writeFile(join(report,'model-scope.json'),JSON.stringify({
    platform:process.platform, activeSelectionPreserved:true, activeRevisionPreserved:true,
    newSessionUsesFirstModel:true, providerRequests:service.provider.requests.length,
  }));

  const imageOnly = {provider:'openai',config:{
    deployment:'illustration',endpoint:'https://images.invalid',language:false,image:true,language_models:{},
    credential:{owner:'rsi.ai.provider.openai',slot:'illustration'},
  }};
  const other = {provider:'deepseek',config:{...definition.config,
    deployment:'deepseek',credential:{...definition.config.credential,slot:'deepseek-2'},
  }};
  const shared = {provider:'deepseek',config:{...definition.config,deployment:'shared-key'}};
  const exclusive = {provider:'deepseek',config:{...definition.config,
    deployment:'exclusive-key',credential:{...definition.config.credential,slot:'other'},
  }};
  assert.equal((await rsiApi(second,protocols.configuration,'provider-credentials','set',3,'mutation',
    {...savedKey,slot:'other'})).status,200);
  const prior = (await read()).body;
  const added = await rsiApi(second,protocols.configuration,'providers','replace',1,'mutation',{
    expected_revision:prior.desired_revision, deployments:[...prior.deployments,imageOnly,other,shared,exclusive],
  });
  assert.equal(added.status,200);
  const defaults = (await rsiApi(second,protocols.settings,'settings','read',1,'read',{namespace:'rsi.agent'})).body;
  const linked = await rsiApi(second,protocols.settings,'settings','set_fields',2,'mutation',{
    namespace:'rsi.agent',expected:{scope_id:defaults.scope_id,revision:defaults.revision},
    fields:{default_reasoning_effort:'high'},
  });
  assert.equal(linked.status,200);
  const configOf = async name => (await read()).body.deployments.find(p => p.config.deployment === name).config;
  const save = async () => {
    await second.locator('[data-action="save-provider"]').click();
    await second.locator('[data-section="provider-editor"]').waitFor({state:'hidden',timeout:5000});
  };
  await openSidebarSettings(second);
  await second.locator('[data-settings-tab="models"]').click();
  for (const [route, description, otherStatus] of [
    ['shared-key','keeps any stored API key','configured'],
    ['exclusive-key','remove its stored API key','missing'],
  ]) {
    await second.locator(`[data-deployment="${route}"] .rsi-models-cred-dot.is-configured`).waitFor();
    await second.locator(`[data-action="remove-provider-${route}"]`).click();
    await second.locator('#rsi-models-delete-desc').filter({hasText:description}).waitFor();
    await second.locator(`[data-action="confirm-remove-${route}"]`).click();
    await second.locator('dialog.is-delete').waitFor({state:'detached'});
    assert.deepEqual(await readKeys(second),['configured',otherStatus]);
  }
  assert.equal(await second.locator('.rsi-receipt-list > :first-child').innerText(),
    'Removed the stored key for deepseek/other.');
  assert.deepEqual((await read()).body.deployments,[...prior.deployments,imageOnly,other]);
  await second.locator('[data-action="edit-provider-illustration"]').click();
  assert.equal(await second.locator('#rsi-model-id-0').count(),0);
  assert(await makeDefault.isDisabled());
  await save();
  assert.deepEqual(await configOf('illustration'),imageOnly.config);
  await second.locator('[data-action="edit-provider-collaboration"]').click();
  await second.locator('[data-action="remove-model-row-0"]').click();
  await save();
  const after = await configOf('collaboration');
  assert.deepEqual(Object.keys(after.language_models),[modelId]);
  for (const field of ['reasoning_efforts','image_input','default_output_tokens']) {
    assert.deepEqual(after[field] ?? {},{},field);
  }
  const defaultModel = second.locator('[data-setting="default-model"]');
  const unavailable = el => [el.value,el.selectedOptions[0]?.disabled];
  assert.deepEqual(await defaultModel.evaluate(unavailable),['collaboration / '+firstModel,true]);
  assert.deepEqual(await second.locator('[data-setting="default-effort"]').evaluate(unavailable),['high',true]);
  const intervening = await rsiApi(first,protocols.settings,'settings','set_fields',2,'mutation',{
    namespace:'rsi.agent',expected:{scope_id:linked.body.scope_id,revision:linked.body.revision},
    fields:{system_prompt:'Preserve this setting.'},
  });
  assert.equal(intervening.status,200);
  await defaultModel.selectOption({label:'No default model'});
  const latest = second.locator('.rsi-receipt-list > :first-child');
  await latest.filter({hasText:'Review the current default model'}).waitFor();
  assert.deepEqual((await rsiApi(first,protocols.settings,'settings','read',1,'read',{namespace:'rsi.agent'})).body,
    intervening.body,'a stale reset must change neither the default model nor its effort');
  assert.deepEqual(await defaultModel.evaluate(unavailable),['collaboration / '+firstModel,true]);
  await defaultModel.press('Home');
  await latest.filter({hasText:'Default conversation model cleared.'}).waitFor();
  assert(await defaultModel.evaluate(el=>el===document.activeElement),'clearing a model retains keyboard focus');
  const agent = await rsiApi(second,protocols.settings,'settings','read',1,'read',{namespace:'rsi.agent'});
  assert.equal(agent.status,200);
  assert.equal(agent.body.revision,intervening.body.revision + 1);
  assert(!Object.hasOwn(agent.body.value,'default_model'));
  assert(!Object.hasOwn(agent.body.value,'default_reasoning_effort'));
  assert.equal(agent.body.value.system_prompt,'Preserve this setting.');
  assert.deepEqual(await sessionModel(active),before,'clearing the default must preserve the active Session');
  await second.locator('[data-action="add-provider"]').click();
  await openAdvanced(second, 'en');
  const deploymentInput = second.locator('#rsi-prov-deployment');
  assert.equal(await deploymentInput.inputValue(),'deepseek-3');
  assert.equal(await second.locator('#rsi-prov-slot').inputValue(),'deepseek-3');
  const longName = 'tenant/produ"t:@' + 'x'.repeat(232);
  assert.equal(longName.length,248);
  await deploymentInput.fill(longName + 'x');
  await second.locator('[data-action="save-provider"]').click();
  await second.locator('.rsi-provider-error:focus').waitFor({timeout:3000});
  await deploymentInput.fill(longName);
  await second.locator('#rsi-prov-endpoint').fill('https://example.invalid');
  await save();
  assert.equal((await configOf(longName)).credential.slot,'deepseek-3');
  await second.locator('[data-action="edit-provider-illustration"]').click();
  await openAdvanced(second, 'en');
  await second.locator('#rsi-prov-secret').fill('not-a-key');
  await second.locator('#rsi-prov-family').selectOption('deepseek');
  assert.equal(await deploymentInput.inputValue(),'illustration');
  assert.equal(await second.locator('#rsi-prov-secret').inputValue(),'');
  assert.equal(await second.locator('#rsi-prov-slot').inputValue(),'deepseek-4');
  await second.locator('#rsi-prov-endpoint').fill('https://example.invalid');
  await save();
  const final = (await read()).body.deployments;
  assert.equal(final.length,4);
  const changed = final.find(p => p.config.deployment === 'illustration');
  assert.equal(changed.provider,'deepseek');
  assert(!('image' in changed.config));
  assert.equal(service.provider.requests.length, 0);
  const quoted = second.locator('[data-deployment^="tenant/"] [data-action^="edit-provider-"]');
  await quoted.click();
  await openAdvanced(second, 'en');
  assert.equal(await deploymentInput.inputValue(),longName);
  await second.locator('[data-section="provider-editor"] [data-action="cancel-provider"]').click();
  assert(await quoted.evaluate(el => el === document.activeElement), 'cancelling a quoted provider editor must return focus to Edit');
  await writeFile(join(report,'names.json'),JSON.stringify({
    platform:process.platform,suggestedSlot:'deepseek-3',accepted:longName.length,
    refused:longName.length+1,retainedIdentity:true,quotedAction:true,clearedKey:true,providerRequests:0,
  }));
  await writeFile(join(report,'profile.json'),JSON.stringify({
    platform:process.platform, preservedExplicitEmptyEffort:true, preservedImageOnly:true,
    removedOverrides:true, staleDefaultPreserved:true, unavailableDefaultCleared:true,
    providerRequests:service.provider.requests.length,
  }));

  // Custom named Responses route: editable request path, per-model image input,
  // ordered reasoning levels with blank Off (protocol disable null) vs literal "off",
  // and custom deployment retry policy with regeneration notice.
  await openCustomAdd(second);
  const advanced = await openAdvanced(second, 'en');
  await second.locator('#rsi-prov-family').selectOption('openai-compatible');
  assert.equal(await second.locator('#rsi-prov-path').inputValue(), '/v1/chat/completions');
  await second.locator('#rsi-prov-family').selectOption('openai');
  assert.equal(await second.locator('#rsi-prov-path').inputValue(), '');
  await second.locator('#rsi-prov-deployment').fill('custom-responses');
  await second.locator('#rsi-prov-endpoint').fill('https://custom-responses.invalid');
  await second.locator('#rsi-prov-path').fill('/proxy/v1/responses');
  await second.locator('#rsi-model-id-0').fill('route-model-a');
  await second.locator('#rsi-model-ctx-0').fill('256K');
  await second.locator('#rsi-model-out-0').fill('16K');

  await second.locator('#rsi-model-img-0').uncheck();
  const reasoning = second.locator('[data-model-reasoning-switch="0"]');
  await checkSettingsSwitch(reasoning);
  await reasoning.press('Space');
  await checkSettingsSwitch(reasoning);
  // Default custom levels for generic routes are ["low", "medium", "high"].
  // Change row 0 from "low" -> "off" (blank API value => protocol disable null),
  // remove "medium", and give "high" the longest supported API value.
  await second.locator('[data-model-options-row="0"] [data-reasoning-level-index="0"] select').selectOption('off');
  assert.equal(await second.locator('[data-model-options-row="0"] [data-reasoning-api-value="off"]').inputValue(), '');
  await second.locator('[data-action="remove-reasoning-level-0-1"]').click();
  const highValue = 'deep_high'.padEnd(255,'x');
  await second.locator('[data-model-options-row="0"] [data-reasoning-api-value="high"]').fill(highValue);
  await second.locator('#rsi-model-reason-def-0').selectOption('high');

  // Add second model row testing literal "off" wire value and explicit image enable.
  await second.locator('[data-action="add-model-row"]').click();
  await second.locator('#rsi-model-id-1').fill('route-model-b');
  await second.locator('#rsi-model-ctx-1').fill('128K');
  await second.locator('#rsi-model-out-1').fill('8192');
  await second.locator('#rsi-model-img-1').uncheck();
  await second.locator('#rsi-model-img-1').check();
  await second.locator('[data-model-reasoning-switch="1"]').click();
  await second.locator('[data-model-options-row="1"] [data-reasoning-level-index="0"] select').selectOption('off');
  await second.locator('[data-model-options-row="1"] [data-reasoning-api-value="off"]').fill('off');
  await second.locator('[data-action="remove-reasoning-level-1-2"]').click();
  await second.locator('[data-action="remove-reasoning-level-1-1"]').click();
  await second.locator('#rsi-model-reason-def-1').selectOption('off');

  // Configure custom deployment retry policy and verify regeneration notice.
  await second.locator('#rsi-retry-mode').selectOption('custom');
  await second.locator('#rsi-retry-max').fill('17');
  await advanced.click();
  await second.locator('[data-action="save-provider"]').click();
  await second.locator('#rsi-retry-max').waitFor();
  assert.equal(await second.locator('#rsi-retry-max').inputValue(), '17');
  await second.locator('#rsi-retry-max').fill('4');
  await second.locator('.rsi-models-retry-fold > summary').click();
  await second.locator('#rsi-retry-initial-delay').fill('250');
  await second.locator('#rsi-retry-max-delay').fill('5000');
  await second.locator('#rsi-retry-jitter').fill('150');
  await second.locator('#rsi-retry-regen').check();
  assert(await second.locator('.rsi-retry-warn').isVisible());
  await second.locator('[data-retry-kind="output_validation"]').uncheck();
  await second.locator('[data-retry-kind="empty_response"]').check();

  const code = second.locator('#rsi-retry-code');
  await code.fill('gateway_busy');
  await code.press('Enter');
  await code.fill('Gateway_Busy');
  await code.press('Enter');
  await second.locator('[data-retry-code="Gateway_Busy"]').uncheck();
  await code.fill('overloaded');

  // Capture English desktop screenshot of expanded custom route options & retry editor (no secret filled).
  await second.locator('[data-section="provider-editor"]').scrollIntoViewIfNeeded();
  await second.screenshot({path:join(report,'models-custom-route-en-1120.png'),fullPage:true});
  await save();

  const customResponses = await configOf('custom-responses');
  assert.equal(customResponses.path, '/proxy/v1/responses');
  assert.deepEqual(customResponses.image_input, {'route-model-a':false,'route-model-b':true});
  assert.deepEqual(customResponses.reasoning_efforts, {
    'route-model-a': {supported:['off','high'], default:'high'},
    'route-model-b': {supported:['off'], default:'off'},
  });
  assert.deepEqual(customResponses.reasoning_values, {
    'route-model-a': {off:null, high:highValue},
  });
  assert.equal(customResponses.retry_policy.max_retries, 4);
  assert.equal(customResponses.retry_policy.initial_delay_ms, 250);
  assert.equal(customResponses.retry_policy.max_delay_ms, 5000);
  assert.equal(customResponses.retry_policy.jitter_per_mille, 150);
  assert.equal(customResponses.retry_policy.allow_language_regeneration, true);
  assert(customResponses.retry_policy.retryable_kinds.includes('empty_response'));
  assert(!customResponses.retry_policy.retryable_kinds.includes('output_validation'));
  assert.deepEqual(customResponses.retry_policy.retryable_codes, ['gateway_busy','overloaded']);

  // Reopen custom-responses to verify blank null vs literal "off" round-trip and rename cleanup.
  await second.locator('[data-action="edit-provider-custom-responses"]').click();
  await openAdvanced(second, 'en');
  assert.equal(await second.locator('#rsi-prov-path').inputValue(), '/proxy/v1/responses');
  assert(await second.locator('[data-retry-code="gateway_busy"]').isChecked());
  assert(await second.locator('[data-retry-code="overloaded"]').isChecked());
  assert.equal(await second.locator('[data-retry-code]').count(), 2);
  await second.locator('[data-section="provider-editor"] [data-action="cancel-provider"]').click();
  await second.locator('[data-action="edit-provider-custom-responses"]').click();
  assert.equal(await second.locator('#rsi-retry-mode').count(), 0);
  await openRow(second, 0);
  assert.equal(await second.locator('[data-model-options-row="0"] [data-reasoning-api-value="off"]').inputValue(), '');
  assert.equal(await second.locator('[data-model-options-row="0"] [data-reasoning-api-value="high"]').inputValue(), highValue);
  await openRow(second, 1);
  assert.equal(await second.locator('[data-model-options-row="1"] [data-reasoning-api-value="off"]').inputValue(), 'off');
  await second.locator('#rsi-model-id-1').fill('route-model-b-renamed');
  await save();
  const renamedConfig = await configOf('custom-responses');
  assert.deepEqual(renamedConfig.retry_policy, customResponses.retry_policy);
  assert(!Object.hasOwn(renamedConfig.language_models, 'route-model-b'));
  assert(Object.hasOwn(renamedConfig.language_models, 'route-model-b-renamed'));
  assert.equal(renamedConfig.image_input['route-model-b-renamed'], true);
  assert(!Object.hasOwn(renamedConfig.image_input, 'route-model-b'));
  assert.deepEqual(renamedConfig.reasoning_efforts['route-model-b-renamed'], {supported:['off'], default:'off'});

  // Custom named compatible Chat route with custom path & disabled retry policy.
  await openCustomAdd(second);
  await openAdvanced(second, 'en');
  await second.locator('#rsi-prov-family').selectOption('openai-compatible');
  await second.locator('#rsi-prov-deployment').fill('custom-chat');
  await second.locator('#rsi-prov-endpoint').fill('https://custom-chat.invalid');
  await second.locator('#rsi-prov-path').fill('/gateway/chat/completions');
  await second.locator('#rsi-model-id-0').fill('chat-v1');
  await second.locator('#rsi-retry-mode').selectOption('disabled');
  await save();
  const customChat = await configOf('custom-chat');
  assert.equal(customChat.path, '/gateway/chat/completions');
  assert.equal(customChat.retry_policy.max_retries, 0);
  assert(customChat.retry_policy.retryable_kinds.length > 0);

  // DeepSeek fixed protocol mapping live sync + no reasoning_values emitted.
  await second.locator('[data-action="edit-provider-deepseek"]').click();
  await openAdvanced(second, 'en');
  await openRow(second, 0);
  await second.locator('[data-model-reasoning-switch="0"]').click();
  const dsOffInput = second.locator('[data-model-options-row="0"] [data-deepseek-fixed-mapping="off"]');
  await second.locator('#rsi-prov-protocol').selectOption('responses');
  assert.match(await dsOffInput.inputValue(), /none · \/responses/);
  await second.locator('#rsi-prov-protocol').selectOption('chat-completions');
  assert.match(await dsOffInput.inputValue(), /Omitted \(disabled\) · \/chat\/completions/);
  await save();
  const deepseekAfter = await configOf('deepseek');
  assert.deepEqual(deepseekAfter.reasoning_efforts['deepseek-flash'], {
    supported:['off','low','high','max'], default:'high',
  });
  assert(!('reasoning_values' in deepseekAfter));

  // Switch to zh-CN and capture 390px visual check of expanded custom route editor.
  await second.locator('[data-settings-tab="general"]').click();
  await second.getByLabel('Language', {exact:true}).selectOption('zh-CN');
  await second.locator('[data-settings-tab="models"]').click();
  await second.setViewportSize({width:390,height:844});
  await second.locator('[data-action="edit-provider-custom-responses"]').click();
  await openRow(second, 0);
  await openAdvanced(second, 'zh-CN');
  assert(await second.locator('.rsi-settings-panel').evaluate(el => el.scrollWidth <= el.clientWidth), 'zh-CN 390px expanded provider editor overflowed');
  await second.screenshot({path:join(report,'models-custom-route-zh-390.png'),fullPage:true});

  // Verify Host restart persistence of all new Models configuration fields.
  const beforeRestart = (await read()).body.deployments;
  await service.restart();
  let afterRestart;
  await waitUntil(async () => {
    try {
      const snap = await read();
      if (snap.status === 200 && Array.isArray(snap.body?.deployments)) {
        afterRestart = snap.body.deployments;
        return true;
      }
    } catch {}
    return false;
  }, 'restarted Host providers snapshot');
  const findDep = (list, name) => list.find(entry => entry.config.deployment === name);
  assert.deepEqual(findDep(afterRestart, 'custom-responses'), findDep(beforeRestart, 'custom-responses'));
  assert.deepEqual(findDep(afterRestart, 'custom-chat'), findDep(beforeRestart, 'custom-chat'));
  assert.deepEqual(findDep(afterRestart, 'deepseek'), findDep(beforeRestart, 'deepseek'));

  await writeFile(join(report,'advanced-models.json'),JSON.stringify({
    platform:process.platform,
    customResponsesPath:customResponses.path,
    customChatPath:customChat.path,
    offNullVsLiteralVerified:true,
    deepseekFixedMappingVerified:true,
    retryDisabledAndCustomVerified:true,
    renameCleanupVerified:true,
    restartPersistenceVerified:true,
    providerRequests:service.provider.requests.length,
  },null,2));
} finally {
  try { await browser?.close(); }
  finally { try { await service?.close(); } finally { await closePaired(); } }
}
