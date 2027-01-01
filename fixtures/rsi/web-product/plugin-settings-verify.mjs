import { openConnectors, serverSettings, verifyManagedMcp } from './mcp-editor-browser.mjs';
import { replyToMcp } from './mcp-fixture.mjs';
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { checkSettingsSwitch, connectWithLocalLaunch, connectWithDeviceReceipt, openSidebarSettings, resizeWorkbench, launchWorkbenchBrowser, writeBrowserResult, protocols, rsiApi } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
await mkdir(report, {recursive:true});
let service, browser, phase = 'startup';
let requests = 0;
const endpoint = createServer(async (request, response) => {
  requests++;
  if (request.headers.authorization !== 'Bearer fixture-bearer') return response.writeHead(401).end();
  return replyToMcp(request,response);
});
await new Promise(resolve => endpoint.listen(0,'127.0.0.1',resolve));
const origin = 'http://127.0.0.1:' + endpoint.address().port;
const desktop = {width:1280,height:850};
const phone = {width:390,height:780};
const shots = [];
async function exercise(locale, owner) {
  const zh = locale === 'zh-CN';
  const page = await browser.newPage({locale,viewport:desktop,hasTouch:true,ignoreHTTPSErrors:true});
  page.setDefaultTimeout(12_000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.name));
  if (owner) await connectWithLocalLaunch(page, owner.launchUrl);
  else await connectWithDeviceReceipt(page,service.origin,service.register('Settings ' + locale));
  const api = (domain,name,op,payload) => rsiApi(page,
    domain === 'settings' ? protocols.settings : protocols.configuration,domain,name,
    name === 'describe' ? 3 : name === 'set_fields' ? 2 : 1,op,payload);
  async function read(namespace) {
    const response = await api('settings','read','read',{namespace});
    assert.equal(response.status,200);
    return response.body;
  }
  const detail = page.locator('[role=tabpanel]:visible .rsi-plugin-detail:visible');
  const shortcuts = page.locator('.rsi-mine-rail');
  const button = name => detail.getByRole('button',{name,exact:true});
  const input = name => detail.locator('[name="' + name + '"]');
  const fieldHint = name => input(name).evaluate(el =>
    document.getElementById(el.getAttribute('aria-describedby'))?.textContent);
  const focused = locator => locator.evaluate(el => document.activeElement === el);
  async function checkActionTarget(button) {
    assert(await button.evaluate(el=>{
      const {left,top,right,bottom,width,height}=el.getBoundingClientRect();
      return width>=44 && height>=44 && [left+2,right-2].every(x=>
        [top+2,bottom-2].every(y=>el.contains(document.elementFromPoint(x,y))));
    }), 'The compact button must own its whole touch target');
  }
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
  async function checkArtwork(name) {
    const glyph = '[data-icon="plugin-artwork-' + name + '"][aria-hidden=true]';
    const width = el => el.getBoundingClientRect().width;
    assert.equal(await shortcuts.locator('.rsi-mine-entry-icon ' + glyph).evaluate(width), 22);
    assert.equal(await detail.locator('.rsi-plugin-hero-icon ' + glyph).evaluate(width), 36);
  }
  async function checkBackFocus() {
    const back = page.locator('.rsi-plugin-back');
    await back.press('Tab');
    await page.keyboard.press('Shift+Tab');
    assert(await back.evaluate(el => {
      const pane = el.closest('.rsi-mine-detail-pane');
      const box = pane.getBoundingClientRect();
      const r = el.getBoundingClientRect();
      const style = getComputedStyle(el);
      const width = parseFloat(style.outlineWidth);
      const edge = Math.max(0, width + parseFloat(style.outlineOffset));
      return el.matches(':focus-visible') && width > 0 && style.outlineColor !== 'rgba(0, 0, 0, 0)'
        && r.top - edge >= box.top && r.bottom + edge <= box.bottom
        && r.left - edge >= box.left && r.right + edge <= box.left + pane.clientWidth;
    }), 'Show the entire Back focus ring inside the detail pane at ' + page.viewportSize().width);
  }
  async function back() {
    const id = await detail.getAttribute('data-plugin-settings');
    await page.getByRole('button', {name:zh ? '返回插件列表':'Back to plugins',exact:true}).click();
    assert(await shortcuts.locator('[data-settings-page="' + id + '"]').evaluate(b => document.activeElement === b));
  }
  async function save() {
    await submit();
    await detail.getByText(zh ? '已保存更改。':'Changes saved.',{exact:true}).waitFor();
    assert(await detail.locator('button[type=submit]').isDisabled());
  }
  async function fieldTargets() {
    const viewport = page.viewportSize();
    for (const width of [320,390,768]) {
      await resizeWorkbench(page, {width,height:844});
      const targets = detail.locator('.rsi-plugin-form :is(input[type=number],select,.rsi-plugin-help-btn,.rsi-field-reset,[data-section="subagent-models"] input,.rsi-subagent-group-head button):visible');
      await targets.first().waitFor();
      const failures = await targets.evaluateAll(nodes => nodes.filter(el => {
        const target = el.tagName === 'SELECT' ? el : el.closest('label') ?? el;
        target.scrollIntoView({block:'center',behavior:'instant'});
        const {x,y,width:w,height:h} = target.getBoundingClientRect();
        return w < 44 || h < 44 || [[1,h/2],[w-1,h/2],[w/2,1],[w/2,h-1],[w/2,h/2]].some(([dx,dy]) =>
          !target.contains(document.elementFromPoint(x+dx,y+dy)));
      }).map(el => el.name || el.dataset.action || el.className));
      assert.deepEqual(failures,[], 'Independent field targets at ' + width);
    }
    await resizeWorkbench(page, viewport);
  }
  if (owner) {
    await page.locator('[data-action=open-plugins]').click();
    const route = {deployment:'fixture',model:'fixture-model'};
    await open('subagent');
    assert.equal(await input('max_depth').inputValue(), '1');
    assert.equal(await input('max_live').inputValue(), '8');
    await capture('subagent-defaults');
    await fieldTargets();
    assert.match(await fieldHint('default_model'), zh ? /父智能体未指定.*角色模型优先/ : /agent.*without choosing.*role.*keeps that model/i);
    await input('max_depth').fill(zh ? '2' : '0');
    await input('max_live').fill(zh ? '3' : '2');
    await save();
    const limits = {max_depth:zh ? 2:0,max_live:zh ? 3:2};
    assert.deepEqual((await read('rsi.subagent')).value,{...limits,enabled:false});
    await fieldTargets();
    const help = detail.locator('.rsi-plugin-help-btn').first();
    await help.evaluate(node => node.scrollIntoView({block:'center',behavior:'instant'}));
    const helpBox = await help.boundingBox();
    await page.touchscreen.tap(helpBox.x + helpBox.width / 2, helpBox.y + helpBox.height - 2);
    assert.equal(await help.getAttribute('aria-expanded'),'true');
    const numberBox = await detail.locator('label:has([name=max_depth])').boundingBox();
    await page.touchscreen.tap(numberBox.x + numberBox.width / 2, numberBox.y + 2);
    assert(await focused(input('max_depth')));
    assert.equal(await help.getAttribute('aria-expanded'),'true');
    await help.click();
    const master = input('enabled');
    const parent = input('allow_parent_model');
    const childRoute = 'fixture / fixture-model';
    const allow = detail.locator('[data-subagent-model="fixture / fixture-model"]');
    const group = detail.getByRole('group',{name:'fixture',exact:true});
    const all = group.getByRole('button',{name:zh?'全选':'Select all'});
    const clear = group.getByRole('button',{name:zh?'清空':'Clear'});
    const provider = group.locator('[aria-controls]');
    const submitButton = detail.locator('button[type=submit]');
    async function toggle(on) {
      await master.setChecked(on);
      await waitUntil(async () => (await read('rsi.subagent')).value.enabled === on, 'live selection switch');
      await detail.locator('input[name=enabled]:enabled').waitFor();
      assert(await focused(master));
    }
    await toggle(true);
    assert(await parent.isChecked() && await parent.isDisabled());
    assert.deepEqual((await read('rsi.subagent')).value,{...limits,enabled:true,allow_parent_model:false});
    await provider.press('Enter');
    assert.equal(await provider.getAttribute('aria-expanded'),'false');
    assert(await allow.isHidden());
    await provider.press('Space');
    await all.click();
    assert(await allow.isChecked());
    await clear.click();
    assert(!await allow.isChecked());
    assert(await parent.isChecked());
    assert(await submitButton.isDisabled());
    await input('default_model').selectOption(childRoute);
    assert(!await parent.isChecked() && await parent.isEnabled());
    assert(await allow.isChecked() && await allow.isDisabled());
    await clear.click();
    assert(await allow.isChecked());
    await parent.check();
    await toggle(false);
    assert(await allow.isHidden());
    await toggle(true);
    assert(await parent.isChecked() && await allow.isChecked());
    await input('default_model').selectOption('');
    assert(!await allow.isChecked());
    await all.click();
    await input('default_model').selectOption(childRoute);
    const selectedChild = await input('default_model').evaluateHandle(el => el.selectedOptions[0]);
    await save();
    assert(await selectedChild.evaluate(option => option.isConnected && option.selected));
    await selectedChild.dispose();
    const child = await read('rsi.subagent');
    const policy = {enabled:true,allowed_models:[route],allow_parent_model:true};
    assert.deepEqual(child.value,{...limits,...policy,default_model:route});
    await back();
    await open('subagent');
    await allow.waitFor();
    assert(await allow.isChecked() && await allow.isDisabled());
    const retainedChoice = await allow.elementHandle();
    assert.equal(await input('default_model').inputValue(),childRoute);
    await fieldTargets();
    await capture('subagent');
    await input('default_model').selectOption('');
    assert(await allow.isChecked() && await allow.isEnabled());
    await input('max_depth').fill('1');
    await save();
    const mixed = await read('rsi.subagent');
    assert.equal(mixed.revision,child.revision + 1);
    assert.deepEqual(mixed.value,{...limits,max_depth:1,...policy});
    await input('default_model').selectOption(childRoute);
    await input('max_depth').fill(String(child.value.max_depth));
    await save();
    assert(await retainedChoice.evaluate(box => box.isConnected && box.checked));
    await retainedChoice.dispose();
    await toggle(false);
    assert.deepEqual((await read('rsi.subagent')).value,{...child.value,enabled:false});
    await toggle(true);
    await detail.locator('[data-action="reset-field-allowed_models"]').click();
    await detail.getByText(zh ? '已恢复继承值。' : 'Restored inherited value.', {exact:true}).waitFor();
    assert(await allow.isChecked() && await allow.isDisabled());
    assert.equal((await read('rsi.subagent')).value.allowed_models,undefined);
    await detail.locator('[data-action="reset-field-max_depth"]').click();
    await detail.getByText(zh ? '已恢复继承值。' : 'Restored inherited value.', {exact:true}).waitFor();
    assert.equal(await input('max_depth').inputValue(), '1');
    assert.equal(await input('max_live').inputValue(), String(limits.max_live));
    for (const expanded of [false, true]) {
      if (expanded) await help.click();
      const depth = await input('max_depth').boundingBox();
      const live = await input('max_live').boundingBox();
      assert.equal(depth.y,live.y,'align both limits when only one has Reset');
    }
    await help.click();
    await resizeWorkbench(page, phone);
    await checkBackFocus();
    await capture('subagent-phone');
    await resizeWorkbench(page, {width:320,height:684});
    await clear.scrollIntoViewIfNeeded();
    await capture('subagent-compact');
    await fieldTargets();
    const required = detail.locator('[data-action="reset-field-allow_parent_model"]');
    const firstPolicy = await read('rsi.subagent');
    assert.equal(await required.innerText(),zh ? '关闭并重置' : 'Turn off and reset');
    await input('max_live').fill('6');
    await required.click();
    await waitUntil(async () => !(await read('rsi.subagent')).value.enabled,'selection reset');
    const stopped = await read('rsi.subagent');
    assert.equal(stopped.revision,firstPolicy.revision + 1);
    assert.equal(stopped.value.allow_parent_model,undefined);
    assert.equal(stopped.value.max_live,limits.max_live);
    assert.equal(await input('max_live').inputValue(),'6');
    assert(await focused(master));
    await toggle(true);
    const current = await read('rsi.subagent');
    const unavailable = {deployment:'absent',model:'old/fixed'};
    const external = await api('settings','set_fields','mutation',{
      namespace:'rsi.subagent',fields:{default_model:unavailable,allowed_models:[unavailable]},
      expected:{scope_id:current.scope_id,revision:current.revision},
    });
    assert.equal(external.status,200);
    await master.press("Space");
    const reload = button(zh ? '刷新':'Reload');
    await reload.waitFor();
    assert(await focused(reload) && await master.isChecked() && await master.isDisabled());
    assert.equal(await input('max_live').inputValue(),'6');
    await reload.click();
    const retained = detail.locator('[data-subagent-model="absent / old/fixed"]');
    await retained.waitFor();
    assert.equal(await input('default_model').inputValue(),'absent / old/fixed');
    assert(await retained.isChecked() && await retained.isDisabled());
    assert(!await submitButton.isEnabled());
    await input('default_model').selectOption('');
    await retained.uncheck();
    await save();
    assert.equal(await retained.count(),0);
    assert.deepEqual((await read('rsi.subagent')).value.allowed_models,[]);
    assert.deepEqual(errors,[]);
    await page.close();
    return;
  }
  phase = locale + ' shared auxiliary model';
  await openSidebarSettings(page);
  await page.locator('[data-settings-tab=models]').click();
  const shared = page.locator('[data-auxiliary-models=shared]');
  const settled = () => shared.locator('select[name=model]:enabled').waitFor();
  const route = {deployment:'fixture',model:'fixture-model'};
  await settled();
  const routePicker = shared.locator('select[name=model]');
  const defaultRoute = await routePicker.inputValue();
  if (defaultRoute !== 'primary') {
    await routePicker.selectOption('primary');
    await settled();
  }
  await routePicker.selectOption('fixture / fixture-model');
  await settled();
  await shared.locator('select[name=reasoning_effort]').selectOption('high');
  await settled();
  const current = (await read('rsi.auxiliary-models')).value;
  assert.deepEqual(current.model,route);
  assert.equal(current.reasoning_effort,'high');
  await page.keyboard.press('Escape');
  await shared.waitFor({state:'detached'});
  await page.locator('[data-action=open-plugins]').click();
  await shortcuts.waitFor();
  assert.equal(await shortcuts.locator('[data-settings-page]').count(),11);
  phase = locale + ' Installed group order and task filtering';
  const groupPages = group => shortcuts.locator('[data-mine-group="' + group + '"] [data-settings-page]')
    .evaluateAll(rows => rows.map(row => row.dataset.settingsPage));
  assert.deepEqual(await groupPages('builtin'),['subagent','search','loop','shell','titles']);
  assert.deepEqual(await groupPages('experimental'),['diagnostics','auto-review','mcp','timeline','translation','session-search']);
  const experimental = shortcuts.locator('[data-mine-group=experimental]');
  const experimentalMore = experimental.locator('.rsi-mine-more-btn');
  assert(await experimental.locator('[data-settings-page=timeline]').isHidden());
  assert.match(await experimentalMore.innerText(),/10/);
  const search = shortcuts.getByRole('searchbox');
  await resizeWorkbench(page, phone);
  phase = locale + ' Host status touch area';
  const statusToggle = page.locator('.rsi-plugin-status summary');
  await statusToggle.scrollIntoViewIfNeeded();
  await checkActionTarget(statusToggle);
  assert(await statusToggle.evaluate(el => el.clientWidth === el.parentElement.clientWidth),
    'Host plugin status should open from either edge of the row');
  await shortcuts.locator('[data-settings-page=subagent]').scrollIntoViewIfNeeded();
  phase = locale + ' Add plugin menu navigation';
  const addOptions = page.locator('[data-action=add-plugin-options]');
  const addMenu = page.locator('.rsi-plugins-add-menu');
  const choices = addMenu.getByRole('button');
  await addOptions.tap();
  await addMenu.waitFor();
  assert(await focused(choices.first()));
  await page.keyboard.press('ArrowDown');
  assert(await focused(choices.nth(1)));
  await page.keyboard.press('Escape');
  await addMenu.waitFor({state:'hidden'});
  assert(await shortcuts.isVisible() && await focused(addOptions));
  await resizeWorkbench(page, desktop);
  await addOptions.press('ArrowDown');
  assert(await focused(choices.first()));
  await resizeWorkbench(page, {width:320,height:160});
  assert(await choices.first().evaluate(el => {
    const r = el.getBoundingClientRect();
    return r.left >= 0 && r.top >= 0 && r.right <= innerWidth && r.bottom <= innerHeight;
  }), 'The focused Add action must stay in view after resizing');
  await page.keyboard.press('End');
  assert(await focused(choices.last()));
  await page.keyboard.press('Escape');
  await addMenu.waitFor({state:'hidden'});
  await resizeWorkbench(page, phone);
  phase = locale + ' clear a plugin search by touch or keyboard';
  const clearSearch = shortcuts.getByRole('button', {name:locale==='en'?'Clear search':'清除搜索',exact:true});
  assert(await clearSearch.isHidden());
  await search.fill('no such plugin');
  assert(await clearSearch.isVisible());
  for(const name of ["refresh-plugins","add-plugin","add-plugin-options"]) {
    await checkActionTarget(page.locator('[data-action="'+name+'"]'));
  }
  await checkActionTarget(clearSearch);
  const clearBox = await clearSearch.boundingBox();
  await page.touchscreen.tap(clearBox.x+2,clearBox.y+2);
  assert.equal(await search.inputValue(),'');
  assert(await search.evaluate(input=>input===document.activeElement));
  assert(await clearSearch.isHidden());
  await search.fill('shell');
  await search.press('Tab');
  assert(await clearSearch.evaluate(button=>button===document.activeElement));
  await page.keyboard.press('Enter');
  assert.equal(await search.inputValue(),'');
  assert(await search.evaluate(input=>input===document.activeElement));
  assert(await experimentalMore.isVisible());
  const connector = await shortcuts.locator('[data-mine-group=connectors]').isHidden()
    ? '[data-settings-page=mcp]' : '[data-action=add-mcp-server]';
  assert(await shortcuts.locator(connector).evaluate(row => {
    const box = row.getBoundingClientRect();
    return box.bottom <= innerHeight && row.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
  }), 'Connectors should be visible on first opening Plugins');
  phase = locale + ' phone entry chevron';
  const arrow = shortcuts.locator('.rsi-mine-entry-row:has([data-settings-page=titles]) .rsi-mine-entry-chevron');
  const arrowBox = await arrow.boundingBox();
  assert(await arrow.evaluate((node,box) =>
    document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2)
      ?.closest('button')?.dataset.settingsPage === 'titles',arrowBox),
    'A precise click on the chevron should reach the row button');
  await page.touchscreen.tap(arrowBox.x + arrowBox.width / 2, arrowBox.y + arrowBox.height / 2);
  assert.equal(await detail.count(),1,'Tapping a visible row chevron should open its detail');
  assert.equal(await detail.getAttribute('data-plugin-settings'),'titles');
  const width = node => node.getBoundingClientRect().width;
  const contentWidth = await detail.evaluate(width);
  await back();
  phase = locale + ' phone width after Enhancements';
  const railWidth = await shortcuts.evaluate(width);
  await shortcuts.locator('[data-aux-row="enhancements"]').click();
  const card = page.locator('[data-enhancement-id]').first();
  await card.waitFor();
  assert.equal(await card.evaluate(width),contentWidth,'Enhancements uses the same phone insets as other details');
  await page.locator('[data-plugin-tab=installed]').click();
  await shortcuts.waitFor();
  assert.equal(await shortcuts.evaluate(width),railWidth,'a hidden enhancement must not shrink the list');
  for (const key of ['auto-review','timeline','translation','session-search']) {
    await search.fill(key);
    assert(await experimentalMore.isHidden());
    await search.press('Enter');
    await detail.locator('h2:focus').waitFor();
    assert.equal(await detail.getAttribute('data-plugin-settings'),key);
    assert.equal(await detail.evaluate(width),contentWidth,'a hidden enhancement must not shrink the current settings');
    await back();
  }
  await search.press('Escape');
  await resizeWorkbench(page, desktop);
  await experimentalMore.press('Enter');
  assert.equal(await experimentalMore.getAttribute('aria-expanded'),'true');
  await shortcuts.locator('[data-aux-row="custom-indexes"]').click();
  const indexes = page.getByRole('switch',{name:/Custom plugin indexes|插件索引/});
  if (await indexes.getAttribute('aria-checked') === 'false') await indexes.press('Space');
  await page.locator('[data-plugin-tab=discover]').waitFor();
  await page.locator('.rsi-plugin-back').click();
  await open('titles');
  const titles = await read('rsi.auxiliary-models');
  const auxiliary = detail.locator('[data-auxiliary-models]');
  const saved = () => auxiliary.getByText(zh ? '已保存更改。':'Changes saved.',{exact:true}).waitFor();
  const generate=auxiliary.locator('input[name="generate_titles"]:enabled');
  await generate.waitFor();
  const effort = input('reasoning_effort');
  await effort.locator('option[value=low]').waitFor({state:'attached'});
  await resizeWorkbench(page, {width:768,height:844});
  assert.equal(await effort.locator('option:checked').textContent(),zh ? '默认 · low':'Default · low');
  assert(await effort.evaluate(select => {
    const style = getComputedStyle(select);
    const context = document.createElement('canvas').getContext('2d');
    context.font = style.font;
    const available = select.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
    return context.measureText(select.selectedOptions[0].textContent).width <= available;
  }), 'The inherited effort must remain readable next to the Installed list');
  await resizeWorkbench(page, desktop);
  assert.equal(await generate.isChecked(),titles.value.generate_titles);
  await checkSettingsSwitch(generate);
  await generate.setChecked(!titles.value.generate_titles);
  await saved();
  await checkSettingsSwitch(generate);
  assert.equal((await read('rsi.auxiliary-models')).value.generate_titles,!titles.value.generate_titles);
  await back();
  for (const [key,field,inherit] of [['titles','session_title','auxiliary'],['auto-review','auto_review','primary'],
      ['timeline','timeline_report','auxiliary'],['translation','translation','auxiliary']]) {
    await open(key);
    await input('model').selectOption('fixture / fixture-model');
    await saved();
    await input('reasoning_effort').selectOption('high');
    await saved();
    const {value} = await read('rsi.auxiliary-models');
    assert.deepEqual(value[field],{model:route,reasoning_effort:'high'});
    assert.deepEqual(value.model,route);
    assert.equal(value.reasoning_effort,'high');
    assert.equal(value.generate_titles,!titles.value.generate_titles);
    if (key==='auto-review') {
      await checkArtwork('auto-review');
      await resizeWorkbench(page, phone);
      await capture('auto-review-phone');
      await resizeWorkbench(page, desktop);
    }
    await input('model').selectOption(inherit);
    await saved();
    assert.equal((await read('rsi.auxiliary-models')).value[field],undefined);
    await back();
  }
  await open('diagnostics');
  await checkArtwork('diagnostics');
  assert(!(await input('diagnostics').isChecked()));
  await input('diagnostics').check();
  await back();
  await open('shell');
  await checkArtwork('terminal');
  const shell = await read('rsi.shell');
  assert.match(await fieldHint('output_bytes'), zh ? /末尾.*完整输出.*可能.*文件/ : /most recent bytes.*full output may.*file/i);
  assert.equal(await fieldHint('timeout_ms'), zh ? '等待结束后，命令转入后台。' :
    'Longer commands continue in the background.');
  assert.match(await input('timeout_ms').evaluate(el => el.labels[0].textContent),
    zh ? /默认前台等待时间（毫秒）/ : /Default foreground wait \(ms\)/);
  await input('timeout_ms').fill('4111');
  await detail.locator('[data-action=discard-plugin-settings]').click();
  assert.equal(await input('timeout_ms').inputValue(),String(shell.value.timeout_ms));
  assert.deepEqual(await read('rsi.shell'),shell);
  await input('timeout_ms').fill('0');
  assert(!(await input('timeout_ms').evaluate(el => el.checkValidity())));
  // Exercise the actual Host rejection independently of the browser's range check.
  const shellSave = detail.locator('button[type=submit]');
  await shellSave.evaluate(button => {
    button.formNoValidate = true;
    button.click();
    button.formNoValidate = false;
  });
  await detail.getByText(zh ? '请检查输入的值后重试。' : 'Check the values and try again.', {exact:true}).waitFor();
  assert.equal(await input('timeout_ms').inputValue(), '0');
  assert.deepEqual(await read('rsi.shell'), shell);
  await capture('shell-rejected');
  await input('timeout_ms').fill('4111');
  assert(await shellSave.isEnabled(), 'Correcting rejected values should allow Save without Reload');
  await shellSave.press('Enter');
  await detail.locator('[data-action="reset-field-timeout_ms"]:visible').waitFor();
  const shellReceipt = detail.getByText(zh ? '已保存更改。':'Changes saved.',{exact:true});
  await shellReceipt.waitFor();
  const corrected = await read('rsi.shell');
  assert.equal(corrected.revision, shell.revision + 1);
  assert.equal(corrected.value.timeout_ms, 4111);
  await input('timeout_ms').fill('3271');
  const listSize = page.getByRole('separator', {name:zh ? '调整插件列表宽度':'Resize plugin list'});
  const area = await listSize.boundingBox();
  const x = area.x + area.width/2;
  const y = area.y + area.height/2;
  await listSize.evaluate(el => el.addEventListener('gotpointercapture', e => {
    el.dataset.dragPointer = String(e.pointerId);
  }));
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x+30, y);
  const captured = await listSize.evaluate(el => {
    const pointer = Number(el.dataset.dragPointer);
    el.releasePointerCapture(pointer);
    return pointer;
  });
  await page.mouse.move(x+31, y);
  await page.mouse.up();
  assert.equal(await listSize.getAttribute('aria-valuenow'),'258');
  await page.mouse.move(x+30,y);
  await page.mouse.down();
  await listSize.dispatchEvent('pointermove',{pointerId:901,clientX:x+90,clientY:y});
  assert.equal(await listSize.getAttribute('aria-valuenow'),'258');
  await listSize.dispatchEvent('pointerup',{pointerId:captured,clientX:x+48,clientY:y});
  await page.mouse.up();
  assert.equal(await listSize.getAttribute('aria-valuenow'),'276');
  await listSize.press('End');
  await resizeWorkbench(page, phone);
  assert(await listSize.isHidden());
  await checkActionTarget(shellSave);
  assert(await shellSave.evaluate(button => {
    const initial = button.clientHeight;
    button.style.fontSize = '26px';
    const fits = button.clientHeight > initial && button.scrollHeight <= button.clientHeight;
    button.style.removeProperty('font-size');
    return fits;
  }), 'Save grows to fit double-size text without clipping');
  assert.equal(await input('timeout_ms').inputValue(),'3271');
  await resizeWorkbench(page, desktop);
  assert.equal(await listSize.getAttribute('aria-valuenow'),'320');
  assert.equal(await input('timeout_ms').inputValue(),'3271');
  await listSize.press('Home');
  const outputBytes = zh ? 8102 : 8101;
  const changed = await api('settings','set_fields','mutation',{
    namespace:'rsi.shell',expected:{scope_id:corrected.scope_id,revision:corrected.revision},fields:{output_bytes:outputBytes},
  });
  assert.equal(changed.status,200);
  await shellSave.press('Enter');
  await detail.getByText(zh ? /草稿已保留/ : /draft is still here/).waitFor();
  assert.equal(await input('timeout_ms').inputValue(),'3271');
  const reload = button(zh ? '刷新':'Reload');
  assert(await focused(reload), 'A conflict should focus Reload');
  assert(await shellSave.isDisabled());
  assert(await detail.locator('[data-action="reset-field-timeout_ms"]').isDisabled(),
    'Reset shares the stale revision and must wait for Reload');
  await capture('shell-conflict');
  await reload.press('Enter');
  await waitUntil(async () => await input('output_bytes').inputValue() === String(outputBytes),'reload accepted values');
  assert(await focused(input('timeout_ms')));
  await input('timeout_ms').fill(zh ? '9000':'8000');
  await shellSave.press('Enter');
  await shellReceipt.waitFor();
  assert(await focused(shellReceipt), 'The receipt should take focus when Save disables itself');
  assert.deepEqual((await read('rsi.shell')).value,{timeout_ms:zh ? 9000:8000,output_bytes:outputBytes});
  await detail.locator('[data-overridden-field="timeout_ms"]:visible').waitFor();
  await fieldTargets();
  await detail.locator('[data-action="reset-field-timeout_ms"]').press('Enter');
  await detail.getByText(zh ? '已恢复继承值。' : 'Restored inherited value.', {exact:true}).waitFor();
  assert(await focused(input('timeout_ms')), 'Reset should focus the affected field');
  assert.deepEqual((await api('settings','describe','read',{namespace:'rsi.shell'})).body.overridden, ['output_bytes']);
  await input('timeout_ms').fill(zh ? '9000':'8000');
  await shellSave.evaluate(save => {
    save.focus();
    save.click();
    save.closest('.rsi-mine-detail-pane').querySelector('.rsi-plugin-back').focus();
  });
  await shellReceipt.waitFor();
  assert(await focused(page.locator('.rsi-plugin-back')), 'A completed save should respect a later focus change');
  assert(await shellSave.isDisabled());
  assert.deepEqual((await read('rsi.shell')).value,{timeout_ms:zh ? 9000:8000,output_bytes:outputBytes});
  await checkBackFocus();
  await capture('shell');
  await back();
  await open('diagnostics');
  await detail.locator('.rsi-diagnostics li').first().waitFor();
  assert(!/3271|810[12]|http|shell|secret/.test(await detail.locator('ol').innerText()));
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
  await fieldTargets();
  await capture('loop');
  await back();
  await open('subagent');
  await input('enabled').waitFor();
  assert(await input('enabled').isDisabled());
  assert(await input('max_live').isDisabled());
  assert(await input('default_model').isDisabled());
  const childPolicy = await read('rsi.subagent');
  const refused = await api('settings','set_fields','mutation',{
    namespace:'rsi.subagent',fields:{enabled:true,allow_parent_model:true},
    expected:{scope_id:childPolicy.scope_id,revision:childPolicy.revision},
  });
  assert.equal(refused.status,401);
  assert.deepEqual(await read('rsi.subagent'),childPolicy);
  await back();
  await open('search');
  await input('web_fetch').waitFor();
  const providers = detail.locator('[data-section="retrieval-providers"]');
  for (const id of ['exa','local','deepseek-search-api','deepseek-fetch-api']) {
    await providers.locator(`option[value="${id}"]`).waitFor({state:'attached'});
  }
  await fieldTargets();
  const provider = input('web_search');
  await provider.evaluate(node => node.scrollIntoView({block:'center',behavior:'instant'}));
  const pickerBox = await provider.boundingBox();
  await page.touchscreen.tap(pickerBox.x + pickerBox.width / 2, pickerBox.y + 2);
  assert(await provider.evaluate(node => node.matches(':open')));
  await page.keyboard.press('Escape');
  // Synthetic key delivery can leave the browser-owned picker open in Firefox.
  assert(await focused(provider), 'Picker Escape leaves focus in the settings page');
  await resizeWorkbench(page, {width:960,height:780});
  await page.mouse.move(0,0);
  assert(await detail.evaluate(section => {
    const back = section.closest('.rsi-mine-detail-pane').querySelector('.rsi-plugin-back');
    const hero = section.querySelector('.rsi-plugin-hero');
    const rect = back.getBoundingClientRect();
    return back.checkVisibility({opacityProperty:true}) && rect.height >= 44 && rect.bottom <= hero.getBoundingClientRect().top;
  }), 'Back must be visible and clear of plugin artwork on tablets');
  await resizeWorkbench(page, phone);
  const status = async (provider = 'exa') => {
    const response = await api('retrieval-credential','status','read',{provider});
    assert.equal(response.status,200);
    assert.equal(response.body.provider,provider);
    return response.body.availability.kind;
  };
  const deepseek = detail.locator('summary').filter({hasText:'DeepSeek'});
  const disclosure = detail.locator('summary').filter({hasText:'Exa'});
  const keyStatus = detail.locator('.rsi-retrieval-keys details[open] [role="status"]');
  assert.equal(await status('deepseek'),'missing');
  const selected = {web_fetch:'deepseek-fetch-api', web_search:'deepseek-search-api'};
  for (const [name,id] of Object.entries(selected)) {
    await input(name).selectOption(id);
    assert.match(await detail.locator(`[data-retrieval-provider="${id}"]`).innerText(),zh ? /按调用计费/ : /paid DeepSeek/);
  }
  await save();
  assert.deepEqual((await read('rsi.retrieval')).value,selected);
  await back();
  await open('search');
  for (const [name,id] of Object.entries(selected)) {
    await input(name).waitFor();
    await waitUntil(async () => await input(name).inputValue() === id,'stored provider');
  }
  await capture('deepseek-providers');
  await input('web_search').selectOption('disabled');
  await deepseek.click();
  await input('secret').fill('fixture-deepseek-key');
  await input('secret').press('Enter');
  await detail.getByText(zh ? '凭据已保存':'Credential saved',{exact:true}).waitFor();
  assert(await focused(keyStatus), 'saving a key keeps focus with its status');
  await page.keyboard.press('Tab');
  assert(await focused(input('secret')));
  assert.deepEqual((await read('rsi.retrieval')).value,selected);
  assert.equal(await input('web_search').inputValue(),'disabled');
  assert.match(await fieldHint('web_search'), zh ? /尚未.*密钥.*保留/ : /if needed.*keeps the key/i);
  await deepseek.click();
  await input('secret').waitFor({state:'detached'});
  assert.equal(await status('deepseek'),'configured');
  assert.equal(await status(),'missing');
  const fetchId = zh ? 'disabled' : 'local';
  const draft = zh ? 'local' : 'disabled';
  const searchId = zh ? 'disabled' : 'exa';
  await input('web_fetch').selectOption(fetchId);
  await input('web_search').selectOption(searchId);
  await save();
  assert.deepEqual((await read('rsi.retrieval')).value,{web_fetch:fetchId,web_search:searchId});
  await resizeWorkbench(page, {width:390,height:510});
  await detail.evaluate(section => {
    const pane = section.closest('.rsi-mine-detail-pane');
    pane.scrollTop = pane.scrollHeight;
  });
  assert(await detail.evaluate(section => {
    const pane = section.closest('.rsi-mine-detail-pane');
    const back = pane.querySelector('.rsi-plugin-back').getBoundingClientRect();
    return pane.scrollTop > 0 && Math.abs(back.top - pane.getBoundingClientRect().top) < 1;
  }), 'Back stays reachable while scrolling a compact settings page');
  await resizeWorkbench(page, phone);
  for (const key of [disclosure,deepseek]) {
    await key.scrollIntoViewIfNeeded();
    assert(await key.evaluate(control => {
      const {left, right, top, bottom, height} = control.getBoundingClientRect();
      const hint = document.querySelector('#plugin-config-web-search-provider-hint');
      return top >= hint.getBoundingClientRect().bottom && height >= 44 && [top + 1, bottom - 1].every(y =>
        control.contains(document.elementFromPoint((left + right) / 2, y)));
    }), 'Each key disclosure is a touch target');
  }
  await disclosure.press('Enter');
  await input('secret').waitFor();
  await capture('search-phone');
  phase = locale + ' credential disclosure';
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
  await input('web_fetch').selectOption(draft);
  const toggle = page.locator('.rsi-plugins [data-action="toggle-navigation"]');
  await toggle.click();
  await page.locator('#rsi-navigation [data-action="toggle-navigation"]').click();
  assert(await toggle.evaluate(btn => document.activeElement === btn));
  assert.equal(await input('web_fetch').inputValue(), draft);
  const installed = page.locator('[data-plugin-tab=installed]');
  await installed.press('ArrowRight');
  assert(await input('secret').evaluate(el => el.value.length > 0));
  await page.locator('[data-plugin-tab=discover]').press('Space');
  await erased(hidden);
  await installed.click();
  assert.equal(await input('web_fetch').inputValue(), draft);
  await input('web_fetch').selectOption(fetchId);
  await disclosure.click();
  await input('secret').fill('fixture-key');
  await button(zh ? '保存密钥':'Save Key').click();
  await detail.getByText(zh ? '凭据已保存':'Credential saved',{exact:true}).waitFor();
  assert.equal(await input('secret').inputValue(),'');
  assert.equal(await status(),'configured');
  if (!zh) {
    await input('web_search').selectOption('disabled');
    await save();
    assert.equal((await read('rsi.retrieval')).value.web_search,'disabled');
    assert.equal(await status(),'configured');
  }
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
  await remove.press('Enter');
  await waitUntil(async () => await status() === 'missing','remove Exa key');
  assert(await focused(keyStatus), 'removing a key keeps focus with its status');
  assert.equal(await status('deepseek'),'configured');
  await disclosure.click();
  await deepseek.click();
  await button(zh ? '断开连接':'Disconnect').click();
  await remove.click();
  await waitUntil(async () => await status('deepseek') === 'missing','remove DeepSeek key');
  phase = locale + ' leaving the credential editor';
  const gone = await unsaved();
  await back();
  await erased(gone);
  assert.equal(await status(),'missing');
  phase = locale + ' compact Connectors shortcut';
  const inventory = page.locator('.rsi-plugin-status');
  assert(await inventory.evaluate(el => el.checkVisibility({opacityProperty:true})));
  const servers = await openConnectors(page);
  await resizeWorkbench(page, desktop);
  phase = locale + ' paired HTTP editor';
  const add = servers.locator('[data-action=add-mcp-server]');
  await add.waitFor();
  assert.equal((await serverSettings(page)).can_manage_stdio,false);
  assert.equal(await servers.getByRole('button',{name:/Import servers|导入服务器/}).count(),0);
  await add.click();
  assert.equal(await input('transport').count(),0);
  await input('id').fill('example');
  await input('url').fill(origin + '/mcp');
  await input('enabled').check();
  await input('authentication').selectOption('oauth');
  await input('client_id').fill('public');
  await input('authorization_endpoint').fill(origin + '/authorize');
  await input('token_endpoint').fill(origin + '/token');
  await capture('mcp-oauth');
  await input('authentication').selectOption('bearer');
  await input('secret').fill('fixture-bearer');
  const before = requests;
  phase = locale + ' HTTP secret save and probe';
  await submit();
  const probe = servers.locator('[data-action=probe-mcp]');
  await probe.waitFor();
  assert(await probe.isEnabled());
  assert.equal(await input('secret').inputValue(),'');
  assert(!JSON.stringify(await serverSettings(page)).includes('fixture-bearer'));
  assert(requests > before);
  const applied = requests;
  await probe.click();
  await servers.locator('footer').getByRole('status').filter({
    hasText:zh ? '已连接，找到 1 个工具。' : 'Connected. Found 1 tool.',
  }).waitFor();
  assert(requests > applied);
  const row = shortcuts.locator('[data-server="example"]');
  const previousServer = await row.elementHandle();
  await input('tool').check();
  await submit();
  await servers.getByRole('status').filter({hasText:/Server settings applied|已应用服务器设置/}).waitFor();
  const latest = await serverSettings(page);
  assert(latest.servers[0].tools.includes('read_example'));
  phase = locale + ' restored server URL';
  const contacted = requests;
  await input('url').fill(origin + '/changed');
  await input('url').fill(origin + '/mcp');
  await input('url').press('Enter');
  const unchanged = servers.locator('footer').getByRole('status');
  assert.equal(await unchanged.innerText(), zh ? '没有需要保存的更改。' : 'No changes to save.');
  assert(await focused(unchanged) && await probe.isEnabled());
  assert.deepEqual((await serverSettings(page)).version,latest.version);
  assert.equal(requests,contacted);
  phase = locale + ' selecting a server from the overview';
  await openConnectors(page);
  await servers.locator('.rsi-mcp-server').click();
  assert.equal(await row.getByRole('button').getAttribute('aria-current'),'page');
  assert.equal(await shortcuts.locator('[aria-current=page]').count(),1);
  phase = locale + ' Installed server switches preserve the editor draft';
  const serverToggle = row.getByRole('switch');
  const quickAdd = shortcuts.locator('[data-action=add-mcp-server]');
  const target = await serverToggle.boundingBox();
  const bounds = await row.boundingBox();
  assert(target.width >= 44 && target.height >= 44 &&
    target.y >= bounds.y && target.y + target.height <= bounds.y + bounds.height);
  await input('url').fill(origin + '/unsaved');
  assert(await previousServer.evaluate(node => {
    if (node.isConnected) return false;
    node.querySelector('.rsi-mine-entry-btn').click();
    const toggle = node.querySelector('[role=switch]');
    toggle.click();
    return !toggle.hasAttribute('aria-disabled');
  }), 'A retired switch cannot start a save');
  await previousServer.dispose();
  assert.equal(await input('url').inputValue(),origin + '/unsaved');
  assert.deepEqual((await serverSettings(page)).version,latest.version);
  await serverToggle.press('Space');
  await waitUntil(async () => await serverToggle.getAttribute('aria-checked') === 'false', 'disabled from list');
  assert(await serverToggle.evaluate(node => node === document.activeElement));
  assert.equal(await input('url').inputValue(),origin + '/unsaved');
  assert(!await input('enabled').isChecked());
  assert.equal((await serverSettings(page)).servers[0].transport.url,origin + '/mcp');
  await quickAdd.tap();
  await input('id').fill('unsaved');
  await serverToggle.tap();
  await waitUntil(async () => await serverToggle.getAttribute('aria-checked') === 'true', 'enabled from list');
  assert.equal(await input('id').inputValue(),'unsaved');
  await row.getByRole('button').tap();
  assert(await input('enabled').isChecked());
  await resizeWorkbench(page, phone);
  await capture('mcp-phone');
  await button(zh ? '移除':'Remove').click();
  await button(zh ? '移除服务器':'Remove server').click();
  await add.waitFor();
  assert.deepEqual((await serverSettings(page)).servers,[]);
  phase = locale + ' Installed filter and Add MCP server';
  await page.locator('.rsi-plugin-back').tap();
  assert(await inventory.evaluate(el => el.checkVisibility({opacityProperty:true})));
  const label = shortcuts.locator('label:has(input[type=search])');
  for (const target of [label,quickAdd]) {
    const {width,height} = await target.boundingBox();
    assert(width >= 44 && height >= 44, 'The filter and Add MCP server need separate touch targets');
  }
  await label.tap({position:{x:10,y:3}});
  assert(await search.evaluate(el => el === document.activeElement));
  await search.fill('connector');
  await search.press('Enter');
  await servers.getByRole('heading',{name:zh ? '飞书':'Feishu', exact:true}).waitFor();
  await page.locator('.rsi-plugin-back').tap();
  assert(await shortcuts.locator('[data-aux-row=connector-feishu]').evaluate(el => el === document.activeElement));
  await search.press('Escape');
  await quickAdd.tap();
  await input('id').waitFor();
  assert.equal(await input('id').inputValue(),'');
  await resizeWorkbench(page, desktop);
  await page.locator('.rsi-plugin-back').click();
  phase = locale + ' folding the current official connector';
  const linear = shortcuts.locator('[data-aux-row=connector-linear]');
  const showMore = shortcuts.locator('[data-mine-group=connectors] .rsi-mine-more-btn');
  assert(!await linear.isVisible());
  await search.fill('linear');
  await search.press('Enter');
  await servers.getByRole('heading',{name:'Linear',exact:true}).waitFor();
  await search.press('Escape');
  const visibleServices = shortcuts.locator('[data-aux-row^=connector-]:visible');
  for (const [action,count] of [['clear',6],['expand',7],['collapse',6]]) {
    if (action !== 'clear') await showMore.press('Enter');
    assert.equal(await visibleServices.count(),count,action);
    assert(await linear.isVisible(),action);
    assert.equal(await linear.getAttribute('aria-current'),'page',action);
  }
  await page.locator('.rsi-plugin-back').press('Enter');
  assert(await linear.evaluate(node => node === document.activeElement));
  assert.equal(await experimentalMore.getAttribute('aria-expanded'),'true');
  assert.equal(await shortcuts.locator('[aria-current=page]').count(),0);
  await open('diagnostics');
  await input('diagnostics').check();
  await page.reload();
  await page.locator('[data-action=open-plugins]').click();
  await open('diagnostics');
  await checkArtwork('diagnostics');
  assert(!(await input('diagnostics').isChecked()));
  assert.deepEqual(errors,[]);
  await page.close();
}

try {
  service = await startService({binary:paired.binary,assets:paired.assets,report});
  browser = await launchWorkbenchBrowser();
  for (const locale of ['en','zh-CN']) {
    const owner = await startService({binary:paired.binary,assets:paired.assets,report:join(report,locale),localWeb:true});
    try { await exercise(locale,owner); } finally { await owner.close(); }
    await exercise(locale);
    phase = locale + ' managed editor';
    await verifyManagedMcp(browser,paired,locale,origin,report,shots);
  }
  await writeBrowserResult(join(report,'result.json'), browser, {platform:process.platform,shots,
    settingsPages:11,sharedModel:true,auxiliaryTasks:4,discardedCredentials:true,staleDraftKept:true,probeAfterSecret:true,managedScan:true,stdioCancelled:true,importSelectionSaved:true,selectedTool:true,clearedOnReload:true});
} catch(error) {
  const line = error.stack?.match(/plugin-settings-verify.mjs:(\d+)/)?.[1];
  throw Error('Plugin settings failed in ' + phase + ' at line ' + line + ' (' + error.name + ')');
} finally {
  endpoint.close();
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
