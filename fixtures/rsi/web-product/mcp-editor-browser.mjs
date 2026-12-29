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
    await detail.getByRole('button',{name:/^(Import servers|导入服务器)/}).click();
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
    await page.setViewportSize({width:390,height:780});
    assert(await dialog.evaluate(node => node.scrollWidth <= node.clientWidth + 1));
    await capture('mcp-import');
    await dialog.getByRole('button').last().click();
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
    await detail.getByRole('button',{name:/^(Add variable|添加变量)$/}).click();
    await input('variable').fill('TOKEN');
    await input('value').fill('temporary-token');
    await input('enabled').check();
    await detail.locator('button[type=submit]').click();
    await confirm.waitFor();
    assert(!(await confirm.innerText()).includes('temporary-token'));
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
    assert.deepEqual(errors,[]);
  } catch(error) {
    await capture('mcp-failure');
    throw error;
  } finally {
    await page.close();
    await service.close();
  }
}
