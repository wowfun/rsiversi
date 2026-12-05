import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {appendFile, mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithDeviceReceipt, launchBrowserOptions} from './workbench-browser.mjs';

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
  const bottom = slots.register({id:'edit-note', order:0, slot:'shell.bottom', render(host) {
    const button = document.createElement('button');
    button.textContent = editTitle;
    button.onclick = () => openNote();
    host.append(button);
  }});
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
    host.append(label, button, useLauncher, details);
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
  return () => { releaseLauncher?.(); panelAction(); footer(); overlay(); settings(); bottom(); };
}`;

let service, browser;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, async configure({config, run}) {
    const directory = join(config, 'notebook-source');
    await mkdir(join(directory, 'client'), {recursive:true, mode:0o700});
    await writeFile(join(directory,'client/index.js'), source);
    await writeFile(join(directory,'package.json'), JSON.stringify({
      format:2, name, version:'1.0.0', target:'portable', dependencies:[],
      files:[{path:'client/index.js', bytes:Buffer.byteLength(source), digest:createHash('sha256').update(source).digest('hex'), executable:false}],
      exports:{client:{kind:'web_assets',path:'client'}}, requires:[{name:'rsi-web-assets-api',version:5}],
    }));
    run(['plugin','install','--local',directory]);
    const configJson = JSON.stringify({enabled_web_modules:[{package:name, export:'client', abi:'rsi-esm-v1', entry:'index.js'}]});
    await appendFile(join(config,'host-profiles/fixture/host.profile.toml'),
      '\n[[steps]]\nkind = "patch"\ntarget = "rsi-plugin-host"\nconfig_json = '+JSON.stringify(configJson)+'\n');
  }});
  browser = await chromium.launch(launchBrowserOptions());
  const results = [];
  for (const locale of ['en', 'zh-CN']) {
    const colorScheme = locale === 'en' ? 'light' : 'dark';
    const context = await browser.newContext({locale, colorScheme, ignoreHTTPSErrors:true, viewport:{width:1000,height:800}});
    const page = await context.newPage();
    await connectWithDeviceReceipt(page, service.origin, service.register(locale + ' notebook verification'));
    const entry = await page.evaluate(name => window.__RSI_WEB_BOOT__.modules.find(m => m.id === name), name);
    assert(entry, 'installed and enabled package must appear in the served boot manifest');
    assert.equal(entry.abi, 'rsi-esm-v1');
    await page.locator('[data-action="open-settings"]').click();
    const dialog = page.getByRole('dialog');
    const backdrop = await dialog.evaluate(el => getComputedStyle(el,'::backdrop').backgroundColor);
    assert.equal(backdrop, colorScheme === 'light' ? 'rgba(0, 0, 0, 0.24)' : 'rgba(0, 0, 0, 0.5)');
    const title = locale === 'en' ? 'Notebook' : '笔记本';
    await dialog.getByRole('tab', {name:title}).click();
    const panel = dialog.getByRole('tabpanel', {name:title});
    const input = panel.getByRole('textbox', {name:title});
    await input.fill(locale === 'en' ? 'Release notes' : '发布笔记');
    await page.locator('textarea[name="prompt"]').evaluate(el => el.focus());
    assert(await input.evaluate(el => el === document.activeElement), 'the composer took focus from the Settings editor');
    await input.dispatchEvent('compositionstart');
    await page.keyboard.press('Escape');
    assert(await dialog.isVisible(), 'Escape dismissed Settings during composition');
    await input.dispatchEvent('compositionend');
    await page.keyboard.press('Shift');
    const close = dialog.locator('[data-action="close-settings"]');
    const summary = panel.locator('summary');
    await summary.press('Tab');
    assert(await close.evaluate(el => el === document.activeElement), 'Tab left Settings from a collapsed disclosure');
    await close.press('Shift+Tab');
    assert(await summary.evaluate(el => el === document.activeElement));
    await input.focus();
    await page.screenshot({path:join(report,locale+'.png')});
    const draft = await input.inputValue();
    await panel.getByRole('button', {name:'OK', exact:true}).click();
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
    await page.setViewportSize({width:1000,height:800});
    await sidebar.locator('[data-action="toggle-navigation"]').click();
    const railLabel = await action.innerText();
    assert.equal(railLabel, locale === 'en' ? 'N' : '笔');
    assert.equal(await action.getAttribute('aria-expanded'), 'false');
    await sidebar.locator('[data-action="open-settings"]').click();
    await dialog.getByRole('tab', {name:title}).click();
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
    results.push({locale, colorScheme, backdrop, entry:entry.entry_url, draft, expandedLabel, railLabel, menuAction:editTitle, overlayDraft:draft, bottomRow:row, railLauncher, expandedLauncher:editTitle});
    await context.close();
  }
  assert.equal(service.provider.requests.length, 0);
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform,browser:browser.version(),results,provider_requests:0},null,2));
} finally {
  try { await browser?.close(); }
  finally { try { await service?.close(); } finally { await closePaired(); } }
}
