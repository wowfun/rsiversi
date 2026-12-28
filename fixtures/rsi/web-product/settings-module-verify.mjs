import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {appendFile, mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {openSidebarSettings, connectWithDeviceReceipt, launchWorkbenchBrowser, writeBrowserResult, protocols, rsiApi, rsiStream} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to the output directory');
await mkdir(report, {recursive:true});
const name = 'fixture.notebook';
const source = `export function activate({slots}) {
  const chinese = document.documentElement.lang.startsWith('zh');
  const title = chinese ? '笔记本' : 'Notebook';
  const editTitle = chinese ? '编辑笔记' : 'Edit note';
  let openNote;
  let releaseLauncher;
  const heading = slots.register({id:'preferences-heading', order:0, slot:'settings.header', render(host) {
    host.textContent = chinese ? '笔记本设置' : 'Notebook settings';
  }});
  const closeLabel = slots.register({id:'preferences-close', order:0, slot:'settings.close', render(host) {
    host.textContent = chinese ? '关闭笔记本设置' : 'Close notebook settings';
  }});
  const preference = slots.register({id:'notebook-preference', order:5, slot:'settings.general.item', render(host) {
    const label = document.createElement('label');
    label.textContent = chinese ? '笔记前缀' : 'Note prefix';
    label.append(document.createElement('input'));
    host.append(label);
  }});
  function renderEditorButton(host) {
    const button = document.createElement('button');
    button.textContent = editTitle;
    button.onclick = () => openNote();
    host.append(button);
  }
  const bottom = slots.register({id:'edit-note', order:0, slot:'shell.bottom', render:renderEditorButton});
  const dataAction = slots.register({id:'edit-note-data', order:0, slot:'settings.general.group.data.item', render:renderEditorButton});
  const headerAction = slots.register({id:'edit-from-header', order:0, slot:'settings.action', render:renderEditorButton});
  const overlay = slots.register({id:'editor', order:0, slot:'shell.overlay', render(host) {
    const dialog = document.createElement('dialog');
    dialog.setAttribute('aria-label', editTitle);
    const label = document.createElement('label');
    label.textContent = editTitle;
    const input = document.createElement('input');
    label.append(document.createElement('br'), input);
    const form = document.createElement('form');
    form.method = 'dialog';
    const done = document.createElement('button');
    done.textContent = chinese ? '完成' : 'Done';
    form.append(label, document.createElement('br'), done);
    dialog.append(form);
    host.append(dialog);
    openNote = () => dialog.showModal();
    return () => { openNote = undefined; dialog.close(); };
  }});
  const settings = slots.register({id:'notes', order:0, title, slot:'settings.section', render(host, context) {
    const label = document.createElement('label');
    label.textContent = title;
    const input = document.createElement('input');
    label.append(input);
    const button = document.createElement('button');
    button.textContent = 'OK';
    button.onclick = context.props.close;
    const useLauncher = document.createElement('button');
    useLauncher.textContent = chinese ? '使用笔记入口' : 'Use notebook launcher';
    useLauncher.onclick = () => {
      releaseLauncher ??= slots.register({id:'preferences', order:0, slot:'sidebar.settings', render(el, ctx) {
        const launcher = document.createElement('button');
        launcher.textContent = ctx.props.wide ? editTitle : (chinese ? '笔' : 'N');
        launcher.setAttribute('aria-label', editTitle);
        launcher.onclick = () => openNote();
        el.append(launcher);
      }});
      context.props.close();
    };
    const details = document.createElement('details');
    const summary = document.createElement('summary');
    summary.textContent = chinese ? '笔记详情' : 'Note details';
    const description = document.createElement('input');
    description.setAttribute('aria-label', chinese ? '描述' : 'Description');
    details.append(summary, description);
    const defaults = document.createElement('button');
    defaults.textContent = chinese ? '使用默认标签' : 'Use default labels';
    defaults.onclick = () => { heading(); closeLabel(); };
    host.append(label, button, useLauncher, defaults, details);
  }});
  const footer = slots.register({id:'notebook', order:0, slot:'sidebar.footer.action', render(host, context) {
    const button = document.createElement('button');
    button.textContent = context.props.wide ? title : (chinese ? '笔' : 'N');
    button.setAttribute('aria-label', title);
    button.setAttribute('aria-expanded', 'false');
    const note = document.createElement('p');
    note.textContent = chinese ? '发布笔记' : 'Release notes';
    const edit = document.createElement('button');
    edit.textContent = editTitle;
    edit.onclick = () => openNote();
    note.append(' ', edit);
    note.hidden = true;
    button.onclick = () => { note.hidden = !note.hidden; button.setAttribute('aria-expanded', String(!note.hidden)); };
    host.append(button, note);
  }});
  const panelAction = slots.register({id:'edit-from-menu', order:0, slot:'sidebar.panellist.actions', render(host, context) {
    const button = document.createElement('button');
    button.setAttribute('role', 'menuitem');
    button.textContent = editTitle;
    button.onclick = () => { context.props.onDismiss(); openNote(); };
    host.append(button);
  }});
  const dismissTip = slots.register({id:'notebook-tip', order:-1, slot:'sidebar.panellist.actions', render(host) {
    const button = document.createElement('button');
    button.setAttribute('role', 'menuitem');
    button.textContent = chinese ? '关闭笔记提示' : 'Dismiss notebook tip';
    button.onclick = () => dismissTip();
    host.append(button);
  }});
  return () => { releaseLauncher?.(); dismissTip(); panelAction(); footer(); overlay(); settings(); preference(); heading(); closeLabel(); headerAction(); dataAction(); bottom(); };
}`;

async function observeNotebook(page, locale) {
  const cursor = `note-${locale}`;
  const filter = {locale, tags:['draft', '笔记']};
  const events = await rsiStream(page, protocols.pluginHost, 'plugin-host', 'observe', 1, {
    topic:'notebook/updates', cursor, payload:filter,
  }, 1);
  assert.equal(events.length, 1);
  const [{host_generation, event}] = events;
  assert.deepEqual(event, {cursor, filter});
  const endpoint = 'notebook/status';
  const denied = await rsiApi(page, protocols.pluginHost, 'plugin-host', 'invoke', 1, 'mutation', {endpoint});
  assert.equal(denied.status, 401);
  await waitUntil(async () => {
    const status = await rsiApi(page, protocols.pluginHost, 'plugin-host', 'query', 1, 'read', {endpoint});
    assert.equal(status.status, 200);
    assert.equal(status.body.host_generation, host_generation);
    assert.equal(status.body.result.owner, false);
    return status.body.result.closed === cursor;
  }, 'Node receives early observation close');
  return {host_generation, cursor};
}

let service, browser;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, async configure({config, run}) {
    const directory = join(config, 'notebook-source');
    await mkdir(join(directory, 'client'), {recursive:true, mode:0o700});
    const hostEntry = Buffer.from(`import {createInterface} from 'node:readline';
const generation = process.argv[2];
const streams = new Map();
let closed = null;
const send = message => process.stdout.write(JSON.stringify({generation, message}) + '\\n');
createInterface({input: process.stdin}).on('line', line => {
  if (!line) return;
  const {message} = JSON.parse(line);
  if (message.kind !== 'request') return;
  const {id, method, payload} = message;
  const reply = value => send({kind:'reply', id, result:{status:'ok', value}});
  if (method === 'extension.hello') return reply({protocol:3});
  if (method === 'extension.ping') return reply(null);
  if (method === 'extension.close') { reply(null); process.exit(0); }
  if (method === 'plugin_host.activate') return reply({});
  if (method === 'plugin_host.api_query') return reply({owner:payload.is_owner, closed});
  if (method === 'plugin_host.api_observe_open') {
    streams.set(payload.stream_id, payload.cursor);
    return reply({initial_events:[{cursor:payload.cursor,filter:payload.payload}],done:false});
  }
  if (method === 'plugin_host.api_observe_close') {
    closed = streams.get(payload.stream_id);
    streams.delete(payload.stream_id);
  }
  reply({ok:true});
});\n`);
    const treeHeader = Buffer.from(JSON.stringify({
      format:1,
      files:[{path:'entry.mjs', bytes:hostEntry.length, digest:createHash('sha256').update(hostEntry).digest('hex'), executable:false}],
    }));
    const treeLen = Buffer.alloc(4);
    treeLen.writeUInt32LE(treeHeader.length, 0);
    const treePrefix = Buffer.concat([Buffer.from('RSITREE1'), treeLen, treeHeader]);
    const treeIndexDigest = createHash('sha256').update(treePrefix).digest('hex');
    const hostTree = Buffer.concat([treePrefix, hostEntry]);
    const processJson = Buffer.from(JSON.stringify({
      format:1,
      cwd:{package:null, payload:'host', path:''},
      arguments:[
        {kind:'path', location:{package:null, payload:'host', path:'entry.mjs'}},
        {kind:'generation'},
      ],
    }));
    await writeFile(join(directory, 'host.rsitree'), hostTree);
    await writeFile(join(directory, 'process.json'), processJson);
    await writeFile(join(directory,'client/index.js'), source);
    await writeFile(join(directory,'package.json'), JSON.stringify({
      format:2, name, version:'1.0.0', target:'portable', dependencies:[],
      files:[
        {path:'client/index.js', bytes:Buffer.byteLength(source), digest:createHash('sha256').update(source).digest('hex'), executable:false},
        {path:'host.rsitree', bytes:hostTree.length, digest:createHash('sha256').update(hostTree).digest('hex'), executable:false},
        {path:'process.json', bytes:processJson.length, digest:createHash('sha256').update(processJson).digest('hex'), executable:false},
      ],
      exports:{
        client:{kind:'web_assets',path:'client'},
        extension:{kind:'process_extension',path:'process.json'},
        host:{kind:'payload_tree',path:'host.rsitree',index_digest:treeIndexDigest},
      },
      requires:[
        {name:'rsi.extension.process',version:2},
        {name:'rsi.plugin.host',version:1},
        {name:'rsi-web-assets-api',version:5},
      ],
    }));
    run(['plugin','install','--local',directory]);
    const nodeJson = JSON.stringify({node:process.execPath});
    const configJson = JSON.stringify({
      runtime:{package:name, process_export:'extension', web_export:{export:'client', entry:'index.js'}},
      public_read_endpoints:['notebook/status'],
      public_observe_topics:['notebook/updates'],
    });
    await appendFile(join(config,'host-profiles/fixture/host.profile.toml'),
      '\n[[steps]]\nkind = "patch"\ntarget = "node-runtime"\nenabled = true\n' +
      '\n[[steps]]\nkind = "patch"\ntarget = "node-runtime"\nconfig_json = '+JSON.stringify(nodeJson)+'\n' +
      '\n[[steps]]\nkind = "patch"\ntarget = "rsi-plugin-host"\nconfig_json = '+JSON.stringify(configJson)+'\n');
  }});
  browser = await launchWorkbenchBrowser();
  const results = [];
  for (const locale of ['en', 'zh-CN']) {
    const colorScheme = locale === 'en' ? 'light' : 'dark';
    const context = await browser.newContext({locale, colorScheme, ignoreHTTPSErrors:true, viewport:{width:1024,height:800}});
    const page = await context.newPage();
    const [entry] = await Promise.all([
      page.waitForResponse(response => new URL(response.url()).pathname === '/api/v2/login')
        .then(response => response.json())
        .then(({boot_manifest}) => boot_manifest.modules.find(item => item.id === name)),
      connectWithDeviceReceipt(page, service.origin, service.register(locale + ' notebook verification')),
    ]);
    assert(entry, 'installed and enabled package must appear in the served boot manifest');
    assert.equal(entry.abi, 'rsi-esm-v1');
    const title = locale === 'en' ? 'Notebook' : '笔记本';
    await page.locator('.rsi-sidebar-footer').getByRole('button', {name:title, exact:true}).waitFor();
    await openSidebarSettings(page);
    const dialog = page.getByRole('dialog');
    const heading = locale === 'en' ? 'Notebook settings' : '笔记本设置';
    const closeLabel = locale === 'en' ? 'Close notebook settings' : '关闭笔记本设置';
    assert.equal(await page.getByRole('dialog', {name:heading, exact:true}).count(), 1);
    assert.equal(await dialog.getByRole('tablist', {name:heading, exact:true}).count(), 1);
    const close = dialog.getByRole('button', {name:closeLabel, exact:true});
    const backdrop = await dialog.evaluate(el => getComputedStyle(el,'::backdrop').backgroundColor);
    assert.equal(backdrop, colorScheme === 'light' ? 'rgba(0, 0, 0, 0.24)' : 'rgba(0, 0, 0, 0.5)');
    const list = dialog.getByRole('tablist');
    const general = list.getByRole('tab', {name:locale === 'en' ? 'General' : '通用设置', exact:true});
    assert(await general.evaluate(el => el === document.activeElement));
    assert.equal(await general.getAttribute('aria-selected'), 'true');
    assert.equal(await list.getAttribute('aria-orientation'), 'vertical');
    const data = dialog.getByRole('region', {name:locale === 'en' ? 'Data management' : '数据管理'});
    const editData = data.getByRole('button', {name:locale === 'en' ? 'Edit note' : '编辑笔记'});
    await editData.press('Enter');
    const dataEditor = page.getByRole('dialog', {name:locale === 'en' ? 'Edit note' : '编辑笔记', exact:true});
    await dataEditor.getByRole('button').click();
    assert(await editData.evaluate(el => el === document.activeElement));
    await page.screenshot({path:join(report,locale+'-data-group.png')});
    const prefix = dialog.getByRole('textbox', {name:locale === 'en' ? 'Note prefix' : '笔记前缀'});
    await prefix.fill('Work');
    assert(await prefix.evaluate(input => {
      const rows = input.closest('[data-slot="settings.general.item"]');
      const order = flag => Boolean(flag & Node.DOCUMENT_POSITION_FOLLOWING);
      return order(rows.querySelector('select').compareDocumentPosition(input))
        && order(input.compareDocumentPosition(rows.querySelector('fieldset')));
    }));
    await general.press('ArrowDown');
    assert.equal(await prefix.count(), 0);
    assert.equal(await list.locator('[data-settings-tab="models"]').getAttribute('aria-selected'), 'true');
    await page.keyboard.press('ArrowUp');
    assert.equal(await prefix.inputValue(), '');
    const systemTheme = dialog.getByRole('radio', {name:locale === 'en' ? 'System' : '跟随系统', exact:true});
    await systemTheme.focus();
    await page.keyboard.press('ArrowLeft');
    await page.locator('html[data-theme=dark]').waitFor();
    assert(await dialog.locator('#rsi-theme-dark').evaluate(el => el.checked && el === document.activeElement));
    await page.keyboard.press('ArrowRight');
    assert(await systemTheme.isChecked());
    const textSize = dialog.getByRole('spinbutton', {name:locale === 'en' ? 'Font size' : '字号大小',exact:true});
    const moreFonts = dialog.getByRole('button', {name:locale === 'en' ? 'More font settings' : '更多字体设置'});
    assert.equal(await textSize.inputValue(),'14');
    await moreFonts.press('Enter');
    const codeSize = dialog.getByRole('spinbutton', {name:locale === 'en' ? 'Code font size' : '代码字号',exact:true});
    const terminalSize = dialog.getByRole('spinbutton', {name:locale === 'en' ? 'Terminal font size' : '终端字号',exact:true});
    assert.equal(await codeSize.inputValue(),'11');
    assert.equal(await terminalSize.inputValue(),'13');
    await textSize.press('ArrowUp');
    await codeSize.press('ArrowUp');
    await terminalSize.press('ArrowDown');
    const appearance = async () => {
      const response = await rsiApi(page, protocols.settings, 'settings', 'read', 1, 'read', {namespace:'rsi.client'});
      assert.equal(response.status,200);
      return response.body.value.appearance;
    };
    await waitUntil(async () => {
      const saved = await appearance();
      return saved.content_font_size === 15 && saved.code_font_size === 12 && saved.terminal_font_size === 12;
    }, 'profile font sizes');
    await terminalSize.fill('21');
    await terminalSize.press('Tab');
    assert.equal(await terminalSize.inputValue(),'12');
    await page.screenshot({path:join(report,locale+'-font-sizes.png')});
    const family = dialog.getByRole('textbox', {name:locale === 'en' ? 'Text font' : '正文字体',exact:true});
    const codeFamily = dialog.getByRole('textbox', {name:locale === 'en' ? 'Code font' : '代码字体',exact:true});
    const terminalFamily = dialog.getByRole('textbox', {name:locale === 'en' ? 'Terminal font' : '终端字体',exact:true});
    await family.fill('Georgia, serif');
    await family.dispatchEvent('keydown',{key:'Enter',isComposing:true});
    assert(await family.evaluate(el => el === document.activeElement));
    await family.press('Enter');
    await codeFamily.fill('Fira Code, monospace');
    await codeFamily.press('Tab');
    await terminalFamily.fill('Consolas');
    await terminalFamily.press('Enter');
    await waitUntil(async () => (await appearance()).terminal_font_family === '"Consolas"', 'profile font families');
    assert.equal(await family.inputValue(), '"Georgia", serif');
    const styles = await page.evaluate(() => {
      const sample = document.createElement('div');
      sample.innerHTML = '<div class="rsi-md-codeblock"><pre><code></code></pre></div><pre class="rsi-terminal-view"></pre>';
      document.body.append(sample);
      const result = [document.body, ...sample.querySelectorAll('code,.rsi-terminal-view')].map(el => getComputedStyle(el).fontFamily);
      sample.remove();
      return result;
    });
    assert.match(styles[0], /^"?Georgia"?, serif, .*sans-serif$/);
    const textFallbacks = styles[0].split(',').map(font => font.trim().replaceAll('"', ''));
    const windows = textFallbacks.indexOf('Segoe UI');
    assert.deepEqual(textFallbacks.slice(windows, windows + 6),
      ['Segoe UI', 'Arial', 'PingFang SC', 'Hiragino Sans GB', 'Microsoft YaHei', 'Noto Sans CJK SC']);
    assert.match(styles[1], /^"Fira Code", monospace, .*monospace$/);
    assert.match(styles[2], /^"?Consolas"?, .*monospace$/);
    await page.screenshot({path:join(report,locale+'-font-families.png')});
    for (const field of [family,codeFamily,terminalFamily]) {
      await field.fill('');
      await field.press('Tab');
    }
    await textSize.press('ArrowDown');
    await codeSize.press('ArrowDown');
    await terminalSize.press('ArrowUp');
    await waitUntil(async () => {
      const saved = await appearance();
      return saved.content_font_size === 14 && saved.code_font_size === 11 && saved.terminal_font_size === 13
        && saved.text_font_family === '' && saved.code_font_family === '' && saved.terminal_font_family === '';
    }, 'restored profile typography');
    assert.equal(await page.evaluate(() => localStorage.getItem('rsi.web.theme')),null);
    assert.equal(await moreFonts.getAttribute('aria-expanded'),'true');
    await page.setViewportSize({width:390,height:844});
    await page.waitForFunction(() => document.querySelector('.rsi-settings-tabs').ariaOrientation === 'horizontal');
    assert.deepEqual(await dialog.boundingBox(), {x:0,y:0,width:390,height:844});
    await general.press('ArrowRight');
    assert.equal(await list.locator('[data-settings-tab="models"]').getAttribute('aria-selected'), 'true');
    await page.setViewportSize({width:1024,height:800});
    await dialog.getByRole('tab', {name:title}).click();
    const panel = dialog.getByRole('tabpanel', {name:title});
    const input = panel.getByRole('textbox', {name:title});
    await input.fill(locale === 'en' ? 'Release notes' : '发布笔记');
    await page.locator('[data-composer-input]').evaluate(el => el.focus());
    assert(await input.evaluate(el => el === document.activeElement), 'the composer took focus from the Settings editor');
    await input.dispatchEvent('compositionstart');
    await page.keyboard.press('Escape');
    assert(await dialog.isVisible(), 'Escape dismissed Settings during composition');
    await input.dispatchEvent('compositionend');
    await page.keyboard.press('Shift');
    const summary = panel.locator('summary');
    await summary.press('Tab');
    const documentAccess = await rsiApi(page, protocols.picker, 'directory-picker', 'settings-document', 1, 'read', null);
    assert.equal(documentAccess.status, 200);
    assert.equal(documentAccess.body, false);
    assert(await dialog.locator('[data-action="open-settings-file"]').isHidden());
    const headerEditor = page.locator('[data-slot="settings.action"]').getByRole('button', {name:locale === 'en' ? 'Edit note' : '编辑笔记'});
    assert(await headerEditor.evaluate(el => el === document.activeElement), 'Tab left Settings from a collapsed disclosure');
    await headerEditor.press('Enter');
    const openedEditor = page.getByRole('dialog', {name:locale === 'en' ? 'Edit note' : '编辑笔记', exact:true});
    await openedEditor.getByRole('textbox').fill('Header action draft');
    await openedEditor.getByRole('button').click();
    assert(await headerEditor.evaluate(el => el === document.activeElement));
    await headerEditor.press('Shift+Tab');
    assert(await summary.evaluate(el => el === document.activeElement));
    await input.focus();
    await page.screenshot({path:join(report,locale+'.png')});
    const draft = await input.inputValue();
    await close.press('Enter');
    assert(await dialog.isHidden());
    assert(await page.locator('[data-action="open-settings"]').evaluate(el => el === document.activeElement));
    const sidebar = page.locator('.rsi-pane-left');
    const action = sidebar.getByRole('button', {name:title, exact:true});
    const expandedLabel = await action.innerText();
    assert.equal(expandedLabel, title);
    const footer = await action.evaluateHandle(button => button.closest('.rsi-sidebar-footer'));
    await sidebar.locator('[data-action="open-plugins"]').click();
    await page.locator('[data-action="close-plugins"]').click();
    assert(await footer.evaluate(el => el.isConnected), 'switching panels detached the installed footer');
    await footer.dispose();
    await action.focus();
    await page.keyboard.press('Enter');
    assert.equal(await action.getAttribute('aria-expanded'), 'true');
    await page.screenshot({path:join(report, locale+'-footer.png')});
    const editTitle = locale === 'en' ? 'Edit note' : '编辑笔记';
    const editor = page.getByRole('dialog', {name:editTitle});
    const more = sidebar.locator('[data-action="more-panels"]');
    await more.press('Enter');
    const menu = page.getByRole('menu', {name:await more.getAttribute('aria-label')});
    await page.keyboard.press('End');
    await page.keyboard.press('ArrowUp');
    assert.equal(await page.locator(':focus').textContent(), locale === 'en' ? 'Dismiss notebook tip' : '关闭笔记提示');
    await page.keyboard.press('Enter');
    assert(await menu.locator('[data-action="browse-plugins"]').evaluate(el => el === document.activeElement));
    await page.keyboard.press('End');
    const lastAction = menu.getByRole('menuitem', {name:editTitle, exact:true});
    assert.equal(await lastAction.count(), 1, 'the installed menu action must be present');
    assert(await lastAction.evaluate(el => el === document.activeElement));
    await page.screenshot({path:join(report, locale+'-panel-action.png')});
    await page.keyboard.press('Enter');
    await editor.waitFor();
    assert(await menu.isHidden());
    assert.equal(await lastAction.count(), 0);
    await page.keyboard.press('Escape');
    await editor.waitFor({state:'hidden'});
    assert(await more.evaluate(el => el === document.activeElement), 'closing the editor returns to its menu launcher');
    const edit = sidebar.getByRole('button', {name:editTitle});
    assert.equal(await page.locator('[data-slot="shell.overlay"] dialog').count(), 1);
    await edit.focus();
    await page.keyboard.press('Enter');
    const note = editor.getByRole('textbox', {name:editTitle});
    await note.fill(draft);
    await page.keyboard.press('Escape');
    assert(await edit.evaluate(el => el === document.activeElement));
    await edit.click();
    await page.setViewportSize({width:390,height:844});
    assert.equal(await note.inputValue(), draft);
    assert(await note.evaluate(el => el === document.activeElement));
    await page.screenshot({path:join(report, locale+'-overlay.png')});
    await editor.getByRole('button', {name:locale === 'en' ? 'Done' : '完成'}).click();
    await editor.waitFor({state:'hidden'});
    const bottom = page.locator('[data-slot="shell.bottom"]');
    const bottomEdit = bottom.getByRole('button', {name:editTitle});
    const row = await bottom.boundingBox();
    assert(row && row.x === 0 && row.width === 390 && row.y + row.height === 844);
    await bottomEdit.focus();
    await page.keyboard.press('Enter');
    assert.equal(await note.inputValue(), draft);
    await page.keyboard.press('Escape');
    assert(await bottomEdit.evaluate(el => el === document.activeElement));
    await page.locator('main:visible [data-action="toggle-navigation"]').click();
    assert(await bottom.evaluate(el => el.inert));
    await bottomEdit.evaluate(el => el.focus());
    assert(!await bottomEdit.evaluate(el => el === document.activeElement));
    await sidebar.locator('[data-action="toggle-navigation"]').click();
    assert(!await bottom.evaluate(el => el.inert));
    await page.screenshot({path:join(report,locale+'-bottom.png')});
    await page.setViewportSize({width:1023,height:800});
    const railLabel = await action.innerText();
    assert.equal(railLabel, locale === 'en' ? 'N' : '笔');
    assert.equal(await action.getAttribute('aria-expanded'), 'false');
    await sidebar.locator('[data-action="open-settings"]').click();
    await dialog.getByRole('tab', {name:title}).click();
    const originalClose = await close.elementHandle();
    await panel.getByRole('button', {name:locale === 'en' ? 'Use default labels' : '使用默认标签'}).click();
    const defaultHeading = locale === 'en' ? 'Settings' : '设置';
    assert.equal(await page.getByRole('dialog', {name:defaultHeading, exact:true}).count(), 1);
    assert.equal(await dialog.getByRole('tablist', {name:defaultHeading, exact:true}).count(), 1);
    const defaultClose = dialog.getByRole('button', {name:locale === 'en' ? 'Close' : '关闭', exact:true});
    assert(await defaultClose.evaluate((el, original) => el === original, originalClose));
    await originalClose.dispose();
    await panel.getByRole('button', {name:locale === 'en' ? 'Use notebook launcher' : '使用笔记入口'}).click();
    const launcher = sidebar.locator('[data-slot="sidebar.settings"]').getByRole('button', {name:editTitle});
    const railLauncher = await launcher.innerText();
    assert.equal(railLauncher, railLabel);
    await sidebar.locator('[data-action="toggle-navigation"]').click();
    assert.equal(await launcher.innerText(), editTitle);
    await launcher.focus();
    await page.keyboard.press('Enter');
    assert.equal(await note.inputValue(), draft);
    await page.keyboard.press('Escape');
    assert(await launcher.evaluate(el => el === document.activeElement));
    await page.screenshot({path:join(report,locale+'-settings-launcher.png')});
    const observation = await observeNotebook(page,locale);
    results.push({locale, colorScheme, heading, closeLabel, defaultHeading, backdrop, entry:entry.entry_url, draft, expandedLabel, railLabel, headerAction:editTitle, menuAction:editTitle, overlayDraft:draft, bottomRow:row, railLauncher, expandedLauncher:editTitle,observation});
    await context.close();
  }
  assert.equal(service.provider.requests.length, 0);
  await writeBrowserResult(join(report,'result.json'), browser, {platform:process.platform,results,provider_requests:0});
} finally {
  try { await browser?.close(); }
  finally { try { await service?.close(); } finally { await closePaired(); } }
}
