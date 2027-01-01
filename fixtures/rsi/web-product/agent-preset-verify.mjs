import assert from 'node:assert/strict';
import {copyFile, mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import { openSidebarSettings,attachSession, chooseDefaultPreset, connectWithDeviceReceipt, createWorkspaceSession, isSessionSettled, launchWorkbenchBrowser, writeBrowserResult, protocols, registerWorkspace, selectBlankWorkspace, rsiApi, submitSessionPrompt, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to the output directory');
await mkdir(report, {recursive:true});
let service, browser;
try {
  const marker = 'PRESET_PROJECT_INSTRUCTION';
  const observed = [];
  service = await startService({binary:paired.binary, assets:paired.assets, report, onRequest(body) {
    observed.push({tools:(body.tools ?? []).map(tool => tool.function.name).sort(),
      instructions:JSON.stringify(body.messages).includes(marker)});
  }, async configure({config,workspace}) {
    await mkdir(join(workspace,'.git'),{recursive:true});
    await writeFile(join(workspace,'AGENTS.md'),marker);
    const broken = join(config,'agent-presets','unusable');
    await mkdir(broken,{recursive:true});
    await writeFile(join(broken,'agent.profile.toml'),'[invalid');
    const directory = join(config,'agent-presets','notes');
    await mkdir(directory,{recursive:true});
    await copyFile(new URL('../../../crates/rsi/core/presets/standard/agent.profile.toml',import.meta.url),join(directory,'agent.profile.toml'));
    await writeFile(join(directory,'preset.toml'),'name = "Notebook"\ndescription = "Session notes"\n');
  }});
  browser = await launchWorkbenchBrowser();
  const results = [];
  const editors = [];
  for (const [locale, width] of [['en',1440], ['zh-CN',390]]) {
    const page = await browser.newPage({locale,ignoreHTTPSErrors:true,viewport:{width,height:844},hasTouch:width===390});
    await connectWithDeviceReceipt(page, service.origin, service.register(locale + ' preset editor'));
    const ws = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await selectBlankWorkspace(page, ws.id);
    const picker = page.locator('[data-action="choose-agent-preset"]');
    await picker.click({timeout:5000});
    const row = page.locator('button[data-preset="notes"]');
    await row.waitFor();
    assert.equal(await page.locator('[data-preset=unusable]').count(),0);
    assert.equal(await row.locator('small').innerText(), 'Session notes');
    assert.equal(await row.getAttribute('aria-description'), 'Session notes');
    await page.keyboard.press('End');
    assert(await row.evaluate(el => el === document.activeElement));
    await page.screenshot({path:join(report,locale+'-catalog.png')});
    assert(await row.evaluate(el => {const r=el.getBoundingClientRect();return el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));}));
    await page.keyboard.press('Enter');
    assert.equal(await picker.textContent(), 'Notebook');
    assert(await picker.evaluate(el => el===document.activeElement));
    if (width === 390) await page.locator('[data-action="toggle-navigation"]:visible').click();
    await page.locator('[data-action="new-session"]').click();
    const identity = page.locator('.rsi-conversation-identity');
    const error = page.locator('.rsi-error-banner:visible');
    await identity.or(error).first().waitFor();
    if (!await identity.isVisible()) assert.fail(await error.innerText());
    const active = page.locator('.rsi-session-item[aria-current="page"]');
    if (width === 390 && !await page.locator('[data-action="footer-menu"]').isVisible()) await page.locator('main:visible [data-action="toggle-navigation"]').click();
    const id = await active.getAttribute('data-session-id');
    const {header} = await attachSession(page,id);
    assert.equal(header.agent_preset_id,'notes');
    results.push({locale,width,preset:header.agent_preset_id,session:id});
    await openSidebarSettings(page);
    await page.locator('[data-settings-tab="agent-presets"]').click();
    const choice = page.locator('.rsi-preset-roster input:checked:enabled');
    assert.equal(await choice.inputValue(), 'ptc');
    const roster = page.locator('.rsi-preset-roster');
    const modes = () => roster.locator('input').evaluateAll(nodes => nodes.map(node => node.value));
    if (!editors.length) assert.deepEqual(await modes(),['ptc','notes','unusable']);
    const broken = roster.locator('li.is-broken');
    assert(await broken.locator('input[value=unusable]').isDisabled());
    assert(await broken.getByRole('button').isEnabled());
    await page.locator('.rsi-mode-heading button').click();
    const advanced = page.locator('.rsi-mode-advanced');
    const chatSwitch = advanced.getByRole('switch',{name:/Chat mode|聊天模式/});
    assert(await advanced.getByRole('switch',{name:/legacy mode|传统模式/}).isDisabled());
    await chatSwitch.check();
    await roster.locator('input[value=chat]').waitFor({state:'attached'});
    await page.keyboard.press('Escape');
    await advanced.waitFor({state:'hidden'});
    assert.deepEqual(await modes(),['ptc','chat','notes','unusable']);
    const cards = roster.getByRole('listitem');
    const author = roster.locator('[data-action="create-agent-preset"]');
    assert(await author.evaluate(button => {
      const row = button.getBoundingClientRect();
      const group = button.previousElementSibling.getBoundingClientRect();
      return row.width === group.width && row.height >= 44 && row.top >= group.bottom;
    }), 'The authoring action follows the user cards and spans their grid');
    await choice.focus();
    assert(await cards.first().locator('strong').evaluate(label => label.scrollWidth <= label.clientWidth),
      'Keyboard focus reveals the complete selected preset name');
    const chat = cards.nth(1);
    const details = chat.getByRole('button',{name:/Mode details|模式说明/});
    const usage = chat.getByRole('button',{name:/How to use|如何使用/});
    assert.equal(await cards.filter({hasText:'Notebook'}).getByRole('button').count(),1);
    const guide = page.locator('.rsi-preset-guide[open]');
    await details.press('Enter');
    await guide.waitFor();
    const tab = guide.getByRole('tab',{selected:true});
    const text = guide.getByRole('tabpanel');
    assert.match(await tab.innerText(),/Mode details|模式说明/);
    assert(await tab.evaluate(el => el===document.activeElement));
    assert.match(await text.innerText(),/workspace file|工作区文件/);
    await text.locator('strong').waitFor();
    await page.keyboard.press('ArrowRight');
    assert.match(await tab.innerText(),/How to use|如何使用/);
    assert.match(await text.innerText(),/Exa.*DeepSeek/);
    assert.match(await text.getByRole('article').innerText(),/Example task|任务示例/);
    assert(await tab.evaluate(el => el.getAttribute('aria-controls')===document.querySelector('.rsi-preset-guide [role=tabpanel]:not([hidden])').id));
    await page.screenshot({path:join(report,locale+'-guide.png')});
    await page.keyboard.press('Escape');
    await guide.waitFor({state:'detached'});
    assert(await details.evaluate(el => el===document.activeElement));
    await usage.press('Enter');
    await guide.waitFor();
    assert.match(await tab.innerText(),/How to use|如何使用/);
    await page.keyboard.press('Home');
    assert.match(await tab.innerText(),/Mode details|模式说明/);
    await page.keyboard.press('Escape');
    await guide.waitFor({state:'detached'});
    assert(await usage.evaluate(el => el===document.activeElement));
    assert.equal(await choice.inputValue(), 'ptc');
    assert(await roster.evaluate(list => list.scrollWidth <= list.clientWidth+1 &&
      [...list.querySelectorAll('button')].every(button => {
        const box = button.getBoundingClientRect();
        return box.width >= 44 && box.height >= 44;
      })));
    results.at(-1).guide = {focusRestored:true, minTarget:44, unchangedDefault:true};
    editors.push({page,choice});
  }
  const [first, second] = editors;
  const original = await createWorkspaceSession(first.page, service.workspace);
  assert.equal(original.header.agent_preset_id, 'ptc');
  assert.equal(service.provider.requests.length, 0);
  await submitSessionPrompt(first.page, original.sessionId, 'Remember this preset.');
  await waitUntil(() => isSessionSettled(first.page, original.sessionId), 'published conversation');
  const publishedRequests = service.provider.requests.length;
  assert(publishedRequests > 0);
  await chooseDefaultPreset(first.page, 'notes');
  assert.equal(await first.choice.inputValue(), 'notes');
  await chooseDefaultPreset(second.page, 'chat');
  await second.page.getByRole('status').filter({hasText:/changed in another window|其他窗口已更改/}).waitFor();
  assert.equal(await second.choice.inputValue(), 'notes');
  for (const [i, {page}] of editors.entries()) {
    await page.screenshot({path:join(report,results[i].locale+'-default.png')});
    await page.close();
  }
  await service.restart();
  const reopened = await browser.newPage({ignoreHTTPSErrors:true});
  await connectWithDeviceReceipt(reopened, service.origin, service.register('reopened preset editor'));
  const inherited = await createWorkspaceSession(reopened, service.workspace);
  const pinned = (await attachSession(reopened, original.sessionId)).header.agent_preset_id;
  assert.equal(inherited.header.agent_preset_id, 'notes');
  assert.equal(pinned, 'ptc');
  assert.equal(service.provider.requests.length, publishedRequests);
  assert(observed.at(-1).instructions);
  async function exercise(preset, tools) {
    const {sessionId,header} = await createWorkspaceSession(reopened, service.workspace, null, preset);
    assert.equal(header.agent_preset_id,preset);
    const before = observed.length;
    await submitSessionPrompt(reopened, sessionId, 'Answer briefly with one word.');
    await waitUntil(() => isSessionSettled(reopened, sessionId), preset+' settled');
    assert.equal(observed.length,before+1);
    assert.deepEqual(observed[before],{tools,instructions:false});
  }
  await exercise('chat',[]);
  const namespace = 'rsi.retrieval';
  const read = await rsiApi(reopened,protocols.settings,'settings','read',1,'read',{namespace});
  assert.equal(read.status,200);
  const {scope_id,revision} = read.body;
  const changed = await rsiApi(reopened,protocols.settings,'settings','set_fields',2,'mutation',{
    namespace,expected:{scope_id,revision},fields:{web_fetch:'local',web_search:'exa'},
  });
  assert.equal(changed.status,200);
  await exercise('chat',['web_fetch','web_search']);
  await exercise('minimal',['output_read',process.platform==='win32'?'pwsh':'bash'].sort());
  await openSidebarSettings(reopened);
  const presetsTab = reopened.locator('[data-settings-tab="agent-presets"]');
  const generalTab = reopened.locator('[data-settings-tab="general"]');
  await presetsTab.click();
  await chooseDefaultPreset(reopened, 'ptc');
  const active = reopened.locator('.rsi-preset-roster input:checked:enabled');
  assert.equal(await active.inputValue(),'ptc');
  await generalTab.click();
  const coding = reopened.locator('#rsi-setting-coding-tools');
  await coding.uncheck();
  const clientSettings = async () => {
    const {status,body} = await rsiApi(reopened,protocols.settings,'settings','read',1,'read',{namespace:'rsi.client'});
    assert.equal(status,200);
    return body.value;
  };
  await waitUntil(async () => (await clientSettings()).coding_tools === false,'Coding Tools disabled');
  await reopened.locator('#rsi-setting-coding-tools:enabled').waitFor();
  await presetsTab.click();
  assert.equal(await active.inputValue(),'ptc');
  const available = await reopened.locator('.rsi-preset-roster input:enabled').evaluateAll(rows => rows.map(row => row.value));
  assert.deepEqual(available,['ptc','chat','notes']);
  await reopened.screenshot({path:join(report,'coding-off.png')});
  await chooseDefaultPreset(reopened, 'notes');
  assert.equal(await active.inputValue(),'notes');
  const requestsBeforeAuthoring = observed.length;
  await reopened.locator('[data-action=create-agent-preset]').click();
  await reopened.locator('.rsi-modal').waitFor({state:'hidden'});
  const authoring = reopened.locator('.rsi-session-item[aria-current="page"]');
  await waitUntil(async () => {
    const id = await authoring.getAttribute('data-session-id');
    return (await attachSession(reopened,id)).header.agent_preset_id === 'ptc';
  },'Agent Mode authoring draft opened');
  assert.equal(observed.length, requestsBeforeAuthoring, 'opening a preset draft must not send a model request');
  await openSidebarSettings(reopened);
  await presetsTab.click();
  assert.equal(await active.inputValue(),'notes');
  await generalTab.click();
  await coding.check();
  await waitUntil(async () => !('coding_tools' in await clientSettings()),'Coding Tools inherited');
  assert.equal((await attachSession(reopened, original.sessionId)).header.agent_preset_id, pinned);
  await writeBrowserResult(join(report,'result.json'), browser, {platform:process.platform,results,
    coding_off:{available,default:'ptc',inherited_on_reset:true},authoring_mode:'ptc',after_authoring:'notes',
    published_with_project_instructions:true,modes:observed.slice(publishedRequests),
    stale_editor_observed:'notes',reopened_pinned:pinned,new_default:inherited.header.agent_preset_id,
    publication_provider_requests:publishedRequests,selection_provider_requests:0});
} finally {
  try {await browser?.close();} finally {try {await service?.close();} finally {await closePaired();}}
}
