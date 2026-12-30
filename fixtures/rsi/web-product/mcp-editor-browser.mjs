import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { startService, waitUntil } from './service.mjs';
import { checkSettingsSwitch, connectWithLocalLaunch, protocols, rsiApi } from './workbench-browser.mjs';

export async function openConnectors(page) {
  const panel = page.locator('[data-plugin-panel]');
  const name = /^(Connectors|连接器)$/;
  await panel.getByRole('button',{name}).click();
  const toggle = panel.getByRole('switch',{name});
  if (await toggle.getAttribute('aria-checked') === 'false') {
    if (await toggle.evaluate(() => matchMedia('(pointer:coarse)').matches)) {
      const {width,height} = await toggle.boundingBox();
      assert(width >= 44 && height >= 44);
      await toggle.tap({position:{x:2,y:2}});
    } else await toggle.press('Space');
  }
  await panel.getByRole('button',{name:/^(Manage servers|管理服务器)$/}).click();
  return panel.locator('[data-plugin-settings="mcp"]');
}

export async function serverSettings(page) {
  const response = await rsiApi(page,protocols.configuration,'mcp-configuration','read',1,'read',{});
  assert.equal(response.status,200);
  return response.body;
}

export async function verifyManagedMcp(browser,paired,locale,origin,report,shots) {
  const service = await startService({binary:paired.binary,assets:paired.assets,report,localWeb:true});
  const page = await browser.newPage({locale,viewport:{width:1280,height:850},ignoreHTTPSErrors:true});
  page.setDefaultTimeout(12_000);
  const errors = [];
  page.on('pageerror',error=>errors.push(error.name));
  const capture = async name => {
    const file = locale + '-' + name + '.png';
    await page.screenshot({path:join(report,file)});
    shots.push(file);
  };
  try {
    const home = service.home;
    await mkdir(join(home,'.codex'),{recursive:true});
    await writeFile(join(home,'.codex','config.toml'),
      '[mcp_servers.docs]\nurl = "' + origin + '/docs"\nbearer_token_env_var = "PRIVATE_TOKEN"\n');
    await writeFile(join(home,'.claude.json'),JSON.stringify({
      mcpServers:{
        command:{command:process.execPath,cwd:home,args:['--version'],env:{API_KEY:'fixture-secret'}},
        docs:{type:'http',url:origin+'/other'},
        relative:{command:'fixture-command',cwd:'folder'},
      },
      projects:{[service.workspace]:{mcpServers:{project:{type:'http',url:origin+'/project'}}}},
    }));
    await connectWithLocalLaunch(page,service.launchUrl);
    await page.locator('[data-action=open-plugins]').click();
    const rail = page.locator('.rsi-mine-rail');
    const filter = rail.getByRole('searchbox');
    await filter.fill('feishu');
    assert.equal(await rail.getByRole('status').innerText(),
      locale === 'en' ? 'No matching plugins found' : '未找到匹配的插件');
    await filter.press('Escape');
    const detail = await openConnectors(page);
    await rail.locator('[data-mine-group=experimental] .rsi-mine-more-btn').press('Enter');
    await rail.locator('[data-settings-page=timeline]').press('Tab');
    assert(await rail.locator('[data-settings-page=translation]').evaluate(el => el === document.activeElement));
    await rail.locator('[data-settings-page=titles]').press('Tab');
    assert(await rail.locator('[data-action=add-mcp-server]').evaluate(el => el === document.activeElement));
    assert((await serverSettings(page)).can_manage_stdio);
    const openImport = detail.getByRole('button',{name:/^(Import servers|导入服务器)/});
    await openImport.click();
    const dialog = page.locator('[data-mcp-import]');
    const choice = name => dialog.locator('input[name="' + name + '"]');
    await dialog.locator('section:nth-of-type(5)').waitFor();
    const text = await dialog.innerText();
    for (const source of ['Codex','Claude Code','Kimi Code','ZCode','Antigravity']) assert(text.includes(source));
    assert(!/PRIVATE_TOKEN|fixture-secret|API_KEY/.test(text));
    assert.equal(await choice('docs').count(),2);
    await choice('docs').first().check();
    assert(await choice('docs').last().isDisabled());
    await choice('command').check();
    const confirmImport = dialog.locator('footer').getByRole('button').last();
    await choice('relative').check();
    assert(await confirmImport.isDisabled());
    await choice('cwd').fill(home);
    assert(await confirmImport.isDisabled());
    await choice('program').fill(process.execPath + 'x');
    assert.equal(await choice('program').evaluate(el => {
      const observer = new MutationObserver(() => {});
      observer.observe(el.closest('dialog'),{subtree:true,attributeFilter:['disabled'],childList:true});
      el.value = el.value.slice(0,-1);
      el.dispatchEvent(new Event('input',{bubbles:true}));
      const writes = observer.takeRecords().length;
      observer.disconnect();
      return writes;
    }),0);
    assert(await confirmImport.isEnabled());
    await choice('relative').uncheck();
    assert(await choice('program').isDisabled() && await choice('cwd').isDisabled());
    await choice('relative').check();
    assert.equal(await choice('program').inputValue(),process.execPath);
    assert(await confirmImport.isEnabled());
    await choice('relative').uncheck();
    assert(await choice('docs').first().isChecked() && await choice('docs').last().isDisabled());
    await page.setViewportSize({width:390,height:780});
    assert(await dialog.evaluate(node => {
      const list = node.querySelector('.rsi-mcp-scan');
      const offset = list.scrollTop;
      list.scrollTop = list.scrollHeight;
      const end = list.querySelector('section:last-of-type').getBoundingClientRect().bottom;
      list.scrollTop = offset;
      return node.scrollWidth <= node.clientWidth + 1 && end <= list.getBoundingClientRect().bottom + 1;
    }));
    await capture('mcp-import');
    await confirmImport.click();
    await dialog.waitFor({state:'detached'});
    const saved = await serverSettings(page);
    assert(saved.servers.every(server=>!server.enabled && !server.tools.length));
    assert.deepEqual(saved.servers.map(server=>server.id).sort(),['command','docs']);
    assert(!/PRIVATE_TOKEN|fixture-secret|API_KEY/.test(JSON.stringify(saved)));
    const toggle = page.locator('[data-server="command"] [role=switch]');
    const confirm = page.locator('.rsi-mcp-dialog');
    await detail.locator('.rsi-plugin-back').click();
    for (const compact of [true,false]) {
      if (!compact) await page.setViewportSize({width:1280,height:850});
      await checkSettingsSwitch(toggle);
      await toggle.press('Space');
      await confirm.waitFor();
      assert((await confirm.innerText()).includes(process.execPath));
      assert(await confirm.getByRole('button').first().evaluate(button => button === document.activeElement));
      await capture(compact ? 'mcp-stdio-confirm-mobile' : 'mcp-stdio-confirm');
      await page.keyboard.press('Escape');
      await confirm.waitFor({state:'detached'});
      assert(await toggle.evaluate(node => node === document.activeElement));
      assert.equal(await toggle.getAttribute('aria-checked'),'false');
    }
    assert.deepEqual((await serverSettings(page)).version,saved.version);
    await rail.locator('[data-action="add-mcp-server"]').click();
    const input = name => detail.locator('[name="' + name + '"]');
    await input('id').fill('local');
    await input('transport').selectOption('stdio');
    await input('program').fill(process.execPath);
    await input('cwd').fill(home);
    await detail.getByRole('button',{name:/^(Add argument|添加参数)$/}).click();
    await input('argument').fill('--version');
    const addVariable = detail.getByRole('button',{name:/^(Add variable|添加变量)$/});
    const names = input('variable');
    await addVariable.click();
    await names.fill('TOKEN');
    await input('private').uncheck();
    await addVariable.click();
    await names.last().fill('TOKEN');
    await input('value').last().fill('temporary-token');
    const rejectDuplicate = async () => {
      await detail.locator('button[type=submit]').click();
      assert(await names.last().evaluate(el => el === document.activeElement && el.validity.customError));
    };
    await rejectDuplicate();
    await names.first().fill('OTHER');
    assert(await names.last().evaluate(el => el.validity.valid));
    await names.first().fill('TOKEN');
    await rejectDuplicate();
    await names.first().locator('..').getByRole('button').click();
    assert(await names.evaluate(el => el.validity.valid));
    assert.equal(await input('value').inputValue(),'temporary-token');
    await input('enabled').check();
    await detail.locator('button[type=submit]').click();
    await confirm.waitFor();
    const review = await confirm.innerText();
    assert(review.includes('TOKEN') && !review.includes('temporary-token'));
    await confirm.getByRole('button').first().click();
    await confirm.waitFor({state:'detached'});
    assert.deepEqual((await serverSettings(page)).version,saved.version);
    await input('enabled').uncheck();
    await capture('mcp-stdio-editor');
    await detail.locator('button[type=submit]').click();
    await page.locator('[data-server="local"]').waitFor();
    await waitUntil(async ()=>await input('value').inputValue() === '', 'submitted secret discarded');
    const current = await serverSettings(page);
    assert(!JSON.stringify(current).includes('temporary-token'));
    const local = current.servers.find(server=>server.id==='local');
    assert.equal(local.transport.environment.TOKEN.kind,'credential');
    assert.equal(local.enabled,false);
    const value = input('value');
    const keep = await value.getAttribute('placeholder');
    assert(keep && !await value.evaluate(el => el.required));
    for (const field of ['program','cwd','argument','variable']) {
      const control = input(field);
      const original = await control.inputValue();
      await control.fill(original + '2');
      assert(await value.evaluate(el => el.required && el.validity.valueMissing));
      assert.notEqual(await value.getAttribute('placeholder'),keep);
      await control.fill(original);
      assert.equal(await value.getAttribute('placeholder'),keep);
      assert(await value.evaluate(el => el.validity.valid));
    }
    await detail.getByRole('button',{name:/^(Add argument|添加参数)$/}).click();
    assert(await value.evaluate(el => el.required));
    await input('argument').last().locator('..').getByRole('button').click();
    assert(!await value.evaluate(el => el.required));
    const submit = detail.locator('button[type=submit]');
    await submit.press('Enter');
    assert(await submit.isDisabled() && await detail.locator('[data-action=probe-mcp]').isDisabled());
    assert(await detail.locator('footer').getByRole('status').evaluate(el => el === document.activeElement));
    assert.deepEqual((await serverSettings(page)).version,current.version);
    await page.setViewportSize({width:320,height:660});
    await input('argument').fill('-v');
    await detail.locator('button[type=submit]').click();
    assert(await value.evaluate(el => {
      const rect = el.getBoundingClientRect();
      return el === document.activeElement && document.elementFromPoint(rect.x + rect.width / 2,rect.y + rect.height / 2) === el;
    }));
    assert.deepEqual((await serverSettings(page)).version,current.version);
    await value.fill('fixture-replacement');
    await detail.locator('button[type=submit]').click();
    await waitUntil(async()=>await value.inputValue() === '' && await value.evaluate(el => !el.required),
      'replacement value discarded after saving');
    const updated = await serverSettings(page);
    const replacement = updated.servers.find(server=>server.id==='local');
    assert.deepEqual(replacement.transport.arguments,['-v']);
    assert.equal(replacement.transport.environment.TOKEN.kind,'credential');
    assert.notDeepEqual(replacement.transport.environment.TOKEN.reference,local.transport.environment.TOKEN.reference);
    assert(!JSON.stringify(updated).includes('fixture-replacement'));

    await detail.getByRole('button',{name:/^(Cancel|取消)$/}).click();
    await openImport.click();
    await choice('project').check();
    const peer = {id:'peer',enabled:false,tools:[],transport:{kind:'streamable_http',url:origin+'/peer'}};
    const changed = await rsiApi(page,protocols.configuration,'mcp-configuration','save',1,'mutation',
      {expected:updated.version,change:{action:'upsert',server:peer}});
    assert.equal(changed.status,200);
    await dialog.getByRole('button').last().click();
    const notice = dialog.getByRole('status');
    await waitUntil(async () => await choice('project').isEnabled() && !!await notice.textContent(), 'import conflict');
    const rejected = await notice.innerText();
    assert(await choice('project').isChecked());
    await page.keyboard.press('Escape');
    await dialog.waitFor({state:'detached'});
    assert.equal(await detail.getByRole('status').innerText(),rejected);
    await detail.getByRole('button',{name:/^(Reload|刷新)$/}).click();
    await detail.locator('.rsi-mcp-server').filter({hasText:'peer'}).waitFor();
    assert.deepEqual((await serverSettings(page)).version,changed.body.saved.version);
    assert.deepEqual(errors,[]);
  } catch(error) {
    await capture('mcp-failure');
    throw error;
  } finally {
    await page.close();
    await service.close();
  }
}
