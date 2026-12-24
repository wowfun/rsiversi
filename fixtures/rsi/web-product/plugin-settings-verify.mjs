import { replyToMcp } from './mcp-fixture.mjs';
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { connectWithDeviceReceipt, launchWorkbenchBrowser, writeBrowserResult, protocols, rsiApi } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
await mkdir(report, {recursive:true});
let service, browser, phase = 'startup';
let requests = 0, holdRefresh;
const endpoint = createServer(async (request, response) => {
  requests++;
  assert.equal(request.headers.authorization, undefined);
  if (holdRefresh) await holdRefresh;
  return replyToMcp(request,response);
});
await new Promise(resolve => endpoint.listen(0,'127.0.0.1',resolve));
const origin = 'http://127.0.0.1:' + endpoint.address().port;
const desktop = {width:1280,height:850};
const phone = {width:390,height:780};
const shots = [];
async function exercise(locale) {
  const zh = locale === 'zh-CN';
  const page = await browser.newPage({locale,viewport:desktop,ignoreHTTPSErrors:true});
  page.setDefaultTimeout(12_000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.name));
  const receipt = service.register('Settings ' + locale);
  await connectWithDeviceReceipt(page,service.origin,receipt);
  const api = (domain,name,op,payload) => rsiApi(page,
    domain === 'settings' ? protocols.settings : protocols.configuration,domain,name,
    name === 'set_fields' || name === 'describe' ? 2 : 1,op,payload);
  async function read(namespace) {
    const response = await api('settings','read','read',{namespace});
    assert.equal(response.status,200);
    return response.body;
  }
  const detail = page.locator('[role=tabpanel]:visible .rsi-plugin-detail');
  const shortcuts = page.locator('.rsi-plugin-shortcuts').filter({has:page.locator('[data-settings-page]')});
  const button = name => detail.getByRole('button',{name,exact:true});
  const input = name => detail.locator('[name="' + name + '"]');
  const submit = () => detail.locator('button[type=submit]').click();
  async function capture(name) {
    const section = page.locator('[id^=rsi-plugins-][role=tabpanel]:visible');
    assert(await section.evaluate(node => node.scrollWidth <= node.clientWidth + 1));
    assert(await section.locator('button:visible').evaluateAll(buttons =>
      buttons.every(b => b.getBoundingClientRect().height >= 24 && b.scrollWidth <= b.clientWidth + 1)));
    const file = locale + '-' + name + '.png';
    await page.screenshot({path:join(report,file)});
    shots.push(file);
  }
  async function open(name) {
    phase = locale + ' ' + name;
    const entry = shortcuts.locator('[data-settings-page="' + name + '"]');
    await entry.focus();
    await page.keyboard.press('Enter');
    await detail.locator('h2:focus').waitFor();
  }
  async function back() {
    const id = await detail.getAttribute('data-plugin-settings');
    await button(zh ? '返回插件列表':'Back to plugins').click();
    assert(await shortcuts.locator('[data-settings-page="' + id + '"]').evaluate(b => document.activeElement === b));
  }
  async function save() {
    await submit();
    await detail.getByText(zh ? '已保存更改。':'Changes saved.',{exact:true}).waitFor();
    assert(await detail.locator('button[type=submit]').isDisabled());
  }
  await page.locator('[data-action=open-plugins]').click();
  await shortcuts.waitFor();
  assert.equal(await shortcuts.locator('button').count(),6);
  await open('diagnostics');
  assert(!(await input('diagnostics').isChecked()));
  await input('diagnostics').check();
  await back();
  await open('shell');
  const shell = await read('rsi.shell');
  await input('timeout_ms').fill('0');
  assert(!(await input('timeout_ms').evaluate(el => el.checkValidity())));
  await input('timeout_ms').fill('3271');
  const listSize = page.getByRole('separator', {name:zh ? '调整插件列表宽度':'Resize plugin list'});
  await listSize.press('End');
  await page.setViewportSize(phone);
  assert(await listSize.isHidden());
  assert.equal(await input('timeout_ms').inputValue(),'3271');
  await page.setViewportSize(desktop);
  assert.equal(await listSize.getAttribute('aria-valuenow'),'320');
  assert.equal(await input('timeout_ms').inputValue(),'3271');
  await listSize.press('Home');
  const changed = await api('settings','set_fields','mutation',{
    namespace:'rsi.shell',expected:{scope_id:shell.scope_id,revision:shell.revision},fields:{output_bytes:8101},
  });
  assert.equal(changed.status,200);
  await submit();
  await detail.getByText(zh ? /草稿已保留/ : /draft is still here/).waitFor();
  assert.equal(await input('timeout_ms').inputValue(),'3271');
  await button(zh ? '刷新':'Reload').click();
  await waitUntil(async () => await input('output_bytes').inputValue() === '8101','reload accepted values');
  await input('timeout_ms').fill(zh ? '9000':'8000');
  await save();
  assert.deepEqual((await read('rsi.shell')).value,{timeout_ms:zh ? 9000:8000,output_bytes:8101});
  await detail.locator('[data-overridden-field="timeout_ms"]:visible').waitFor();
  await detail.locator('[data-action="reset-field-timeout_ms"]').click();
  await detail.getByText(zh ? '已恢复继承值。' : 'Restored inherited value.', {exact:true}).waitFor();
  assert.deepEqual((await api('settings','describe','read',{namespace:'rsi.shell'})).body.overridden, ['output_bytes']);
  await input('timeout_ms').fill(zh ? '9000':'8000');
  await save();
  assert.deepEqual((await read('rsi.shell')).value,{timeout_ms:zh ? 9000:8000,output_bytes:8101});
  await capture('shell');
  await back();
  await open('diagnostics');
  await detail.locator('.rsi-diagnostics li').first().waitFor();
  assert(!/3271|8101|http|shell|secret/.test(await detail.locator('ol').innerText()));
  await capture('diagnostics');
  await button(zh ? '清空日志':'Clear log').click();
  assert.equal(await detail.locator('li').count(),0);
  await input('diagnostics').uncheck();
  await back();

  await open('loop');
  const calls = zh ? 3 : 2;
  await input('max_parallel_tool_calls').fill(String(calls));
  await save();
  assert.equal((await read('rsi.agent-loop')).value.max_parallel_tool_calls,calls);
  await capture('loop');
  await back();
  await open('subagent');
  await input('max_depth').fill(zh ? '2' : '0');
  await input('max_live').fill(zh ? '3' : '2');
  await input('allowed_models_mode').selectOption('disallow');
  await save();
  assert.deepEqual((await read('rsi.subagent')).value,{max_depth:zh ? 2:0,max_live:zh ? 3:2,allowed_models:[]});
  await detail.locator('[data-action="reset-field-allowed_models"]').click();
  await detail.getByText(zh ? '已恢复继承值。' : 'Restored inherited value.', {exact:true}).waitFor();
  assert.deepEqual((await read('rsi.subagent')).value,{max_depth:zh ? 2:0,max_live:zh ? 3:2});
  await page.setViewportSize(phone);
  await capture('subagent-phone');
  await back();
  await open('search');
  await input('web_fetch').waitFor();
  const providers = detail.locator('[data-section="retrieval-providers"]');
  await providers.locator('[data-retrieval-provider="exa"]').waitFor();
  await providers.locator('[data-retrieval-provider="local"]').waitFor();
  await input('web_fetch').selectOption(String(!zh));
  await input('web_search').selectOption(String(!zh));
  await save();
  assert.deepEqual((await read('rsi.retrieval')).value,{web_fetch:!zh,web_search:!zh});
  await detail.locator('summary').click();
  await input('secret').waitFor();
  await capture('search-phone');
  phase = locale + ' credential disclosure';
  const disclosure = detail.locator('summary');
  const unsaved = async () => {
    await input('secret').fill('fixture-discard');
    return input('secret').elementHandle();
  };
  const erased = async handle => {
    await input('secret').waitFor({state:'detached'});
    assert(await handle.evaluate(el => el.value === ''), 'the retired field still has a value');
    await handle.dispose();
  };
  const closed = await unsaved();
  await disclosure.click();
  await erased(closed);
  await disclosure.click();
  const hidden = await unsaved();
  phase = locale + ' switching tabs with unsaved settings';
  await input('web_fetch').selectOption(String(zh));
  const toggle = page.locator('.rsi-plugins [data-action="toggle-navigation"]');
  await toggle.click();
  await page.locator('#rsi-navigation [data-action="toggle-navigation"]').click();
  assert(await toggle.evaluate(btn => document.activeElement === btn));
  assert.equal(await input('web_fetch').inputValue(), String(zh));
  const installed = page.locator('[data-plugin-tab=installed]');
  await installed.press('ArrowRight');
  assert(await input('secret').evaluate(el => el.value.length > 0));
  await page.locator('[data-plugin-tab=discover]').press('Space');
  await erased(hidden);
  await installed.click();
  assert.equal(await input('web_fetch').inputValue(), String(zh));
  await input('web_fetch').selectOption(String(!zh));
  await disclosure.click();
  await input('secret').fill('fixture-key');
  await button(zh ? '保存密钥':'Save Key').click();
  await detail.getByText(zh ? '凭据已保存':'Credential saved',{exact:true}).waitFor();
  assert.equal(await input('secret').inputValue(),'');
  const status = async () => (await api('exa-credential','status','read',{})).body.availability.kind;
  assert.equal(await status(),'configured');
  const replaced = await unsaved();
  await button(zh ? '断开连接':'Disconnect').click();
  await erased(replaced);
  const remove = button(zh ? '移除凭据':'Remove credential');
  const previous = await remove.elementHandle();
  await disclosure.click();
  await remove.waitFor({state:'detached'});
  await disclosure.click();
  await input('secret').waitFor();
  await previous.evaluate(btn => btn.click());
  await previous.dispose();
  assert.equal(await status(),'configured');
  await button(zh ? '断开连接':'Disconnect').click();
  await remove.click();
  await waitUntil(async () => await status() === 'missing','remove Exa key');
  phase = locale + ' leaving the credential editor';
  const gone = await unsaved();
  await back();
  await erased(gone);
  assert.equal(await status(),'missing');
  await page.setViewportSize(desktop);
  phase = locale + ' MCP shortcut';
  const connectors = page.locator('[data-plugin-tab=connectors]');
  const add = button(zh ? '添加 HTTP 服务器':'Add HTTP server');
  const edit = button(zh ? '编辑':'Edit');
  const cancel = button(zh ? '取消':'Cancel');
  const focused = target => target.evaluate(node => document.activeElement === node);
  await open('mcp');
  assert.equal(await connectors.getAttribute('aria-selected'), 'true');
  await add.click();
  await cancel.click();
  assert(await focused(add));
  await installed.click();
  await connectors.click();
  await add.waitFor();
  assert(await focused(connectors));
  await add.click();
  await input('id').fill('example');
  await input('url').fill(origin + '/mcp');
  await installed.click();
  await connectors.click();
  assert.equal(await input('id').inputValue(), 'example');
  await input('enabled').check();
  await input('authentication').selectOption('oauth');
  await input('client_id').fill('public');
  await input('authorization_endpoint').fill(origin + '/authorize');
  await input('token_endpoint').fill(origin + '/token');
  await capture('mcp-oauth');
  await input('authentication').selectOption('none');
  const before = requests;
  phase = locale + ' HTTP save';
  await submit();
  await detail.locator('[data-server=example]').waitFor();
  assert.equal(requests,before);
  assert(await focused(edit));
  await edit.click();
  await cancel.click();
  assert(await focused(edit));
  const refresh = button(zh ? '刷新全部工具':'Refresh all tools');
  phase = locale + ' tool discovery';
  await refresh.click();
  await detail.getByText(zh ? '已就绪':'Ready',{exact:true}).waitFor();
  assert(requests > before);
  assert(await focused(refresh));
  await edit.click();
  await input('tool').check();
  await submit();
  await detail.locator('[data-server=example]').waitFor();
  const initial = requests;
  const gate = Promise.withResolvers();
  holdRefresh = gate.promise;
  try {
    await refresh.click();
    await waitUntil(() => requests > initial, 'in-flight tool discovery');
    await connectors.focus();
  } finally {
    holdRefresh = undefined;
    gate.resolve();
  }
  await detail.getByText(zh ? '已就绪':'Ready',{exact:true}).waitFor();
  assert(await focused(connectors));
  assert.deepEqual((await read('rsi.mcp')).value.servers[0].tools,['read_example']);
  const active = await api('mcp-configuration','status','read',{});
  assert(active.body.servers.some(server => server.id === 'example' && server.tools.some(tool => tool.name === 'read_example' && tool.selected)));
  await page.setViewportSize(phone);
  await capture('mcp-phone');
  await button(zh ? '删除':'Delete').click();
  await button(zh ? '移除服务器':'Remove server').click();
  await detail.locator('[data-server=example]').waitFor({state:'detached'});
  assert.deepEqual((await read('rsi.mcp')).value.servers,[]);
  assert(await focused(add));
  await refresh.click();
  await detail.getByText(zh ? '工具已刷新。':'Tools refreshed.',{exact:true}).waitFor();
  phase = locale + ' MCP import review';
  const beforeImport = requests;
  const importer = button(zh ? '导入服务器…' : 'Import servers…');
  const choices = input('candidate');
  const choice = path => detail.locator('input[name=candidate][value="' + origin + path + '"]');
  const choose = async (...files) => {
    const picker = page.waitForEvent('filechooser');
    await importer.click();
    await (await picker).setFiles(files);
  };
  const file = (name, content) => ({name, mimeType:'text/plain',buffer:Buffer.from(content)});
  const config = file('config.toml', [
    '[mcp_servers.notes]',
    'url = "' + origin + '/notes"',
    'bearer_token_env_var = "private"',
    '[mcp_servers.docs]',
    'url = "' + origin + '/docs"',
    'enabled = false',
  ].join('\n'));
  const projectPath = '/project/' + 'x'.repeat(93);
  const claude = file('.claude.json', JSON.stringify({
    mcpServers:{
      notes:{type:'http',url:origin+'/wiki',headers:{Authorization:'private'}},
      search:{type:'streamable-http',url:origin+'/search?set=all'},
      command:{command:'private'},
    },
    projects:{'/private/example':{mcpServers:{project:{type:'http',url:origin+projectPath}}}},
  }));
  const one = button(zh ? '导入所选项（1）':'Import selected (1)');
  const invalid = file('broken.toml','[private');
  await choose(invalid);
  await detail.getByText(zh ? /有文件无法读取/ : /Could not read a file/).waitFor();
  assert(await focused(importer));
  const many = Object.fromEntries(Array.from({length:65}, (_,i) => ['team-'+i,{type:'http',url:origin+'/mcp'}]));
  await choose(file('teams.json', JSON.stringify({mcpServers:many})));
  const tooMany = button(zh ? '导入所选项（65）' : 'Import selected (65)');
  assert(await tooMany.isDisabled());
  await choices.first().uncheck();
  assert(await button(zh ? '导入所选项（64）' : 'Import selected (64)').isEnabled());
  await cancel.click();
  await choose(config,claude);
  await one.waitFor();
  assert.equal(await choices.count(),5);
  assert(await focused(choice('/notes')));
  assert(await choice('/notes').isChecked());
  assert(!await choice('/docs').isChecked());
  assert(!await choice(projectPath).isChecked());
  assert(!await choice('/search?set=all').isChecked());
  assert(!await detail.getByText(/private/).count());
  const inView = node => {
    const rect = node.getBoundingClientRect();
    return node.contains(document.elementFromPoint(rect.x+rect.width/2,rect.y+rect.height/2));
  };
  assert(await one.evaluate(inView));
  await capture('mcp-import-phone');
  for (let index=1; index<5; index++) {
    await page.keyboard.press('Tab');
    assert(await focused(choices.nth(index)));
    assert(await choices.nth(index).evaluate(inView));
  }
  await page.keyboard.press('Space');
  assert(await choice(projectPath).isChecked());
  await capture('mcp-import-long');
  await choice('/wiki').check();
  await installed.click();
  await connectors.click();
  assert(await focused(detail.locator('h2')));
  assert(await choice('/wiki').isChecked());
  assert(await choice(projectPath).isChecked());
  assert(!await choice('/notes').isChecked());
  await cancel.click();
  assert(await focused(importer));
  const original = await read('rsi.mcp');
  assert.deepEqual(original.value.servers,[]);
  await page.setViewportSize(desktop);
  phase = locale + ' stale import';
  await choose(config,claude);
  await one.waitFor();
  const existing = {id:'docs',enabled:false,tools:[],resource_templates:false,
    transport:{kind:'streamable_http',url:origin+'/existing'}};
  const concurrent = await api('settings','set_fields','mutation',{
    namespace:'rsi.mcp',expected:{scope_id:original.scope_id,revision:original.revision},fields:{servers:[existing]},
  });
  assert.equal(concurrent.status,200);
  await one.click();
  await detail.getByText(zh ? /草稿已保留/ : /draft is still here/).waitFor();
  assert(await choice('/notes').isChecked());
  await button(zh ? '刷新':'Reload').click();
  await detail.locator('[data-server=docs]').waitFor();
  phase = locale + ' import save';
  await choose(config,claude);
  await one.waitFor();
  assert(await choice('/docs').isDisabled());
  await choice('/wiki').check();
  await choice(projectPath).check();
  await capture('mcp-import');
  await button(zh ? '导入所选项（2）':'Import selected (2)').click();
  const imported = detail.locator('[data-server=notes]');
  await imported.waitFor();
  assert(await focused(imported.getByRole('button',{name:zh?'编辑':'Edit'})));
  const saved = (await read('rsi.mcp')).value.servers;
  assert.deepEqual(saved.map(server => [server.id,server.enabled,server.transport.url]),
    [['docs',false,origin+'/existing'],['notes',true,origin+'/wiki'],['project',true,origin+projectPath]]);
  for (const server of saved.slice(1)) {
    assert.equal(server.transport.kind,'streamable_http');
    assert(!server.transport.credential && !server.transport.oauth && !server.resource_templates);
    assert.deepEqual(server.tools,[]);
  }
  assert(!JSON.stringify(saved).includes('private'));
  await choose(file('again.json',JSON.stringify({mcpServers:{notes:{type:'http',url:origin+'/wiki'}}})));
  await detail.getByText(zh ? '这些服务器已配置。':'These servers are already configured.').waitFor();
  assert.equal(await choices.count(),0);
  assert.equal(requests,beforeImport);
  for (const server of saved) {
    const row = detail.locator('[data-server=' + server.id + ']');
    await row.getByRole('button',{name:zh?'删除':'Delete',exact:true}).click();
    await button(zh ? '移除服务器':'Remove server').click();
    await row.waitFor({state:'detached'});
  }
  await refresh.click();
  await detail.getByText(zh ? '工具已刷新。':'Tools refreshed.',{exact:true}).waitFor();
  assert.equal(requests,beforeImport);
  await installed.click();
  await open('diagnostics');
  await input('diagnostics').check();
  await page.reload();
  await page.locator('[data-action=open-plugins]').click();
  await open('diagnostics');
  assert(!(await input('diagnostics').isChecked()));
  assert.deepEqual(errors,[]);
  await page.close();
}

try {
  service = await startService({binary:paired.binary,assets:paired.assets,report});
  browser = await launchWorkbenchBrowser();
  for (const locale of ['en','zh-CN']) await exercise(locale);
  await writeBrowserResult(join(report,'result.json'), browser, {platform:process.platform,shots,
    settingsPages:6,serverFocus:true,serverDraftKept:true,discardedCredentials:true,staleDraftKept:true,explicitMcpRefresh:true,mcpFileReview:true,importTabRetained:true,importStaleDraftKept:true,importSelectionSaved:true,selectedTool:true,clearedOnReload:true});
} catch(error) {
  const line = error.stack?.match(/plugin-settings-verify.mjs:(\d+)/)?.[1];
  throw Error('Plugin settings failed in ' + phase + ' at line ' + line + ' (' + error.name + ')');
} finally {
  endpoint.close();
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
