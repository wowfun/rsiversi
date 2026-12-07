import assert from 'node:assert/strict';
import {mkdir,writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {paired,closePaired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {attachSession,connectWithDeviceReceipt,launchBrowserOptions} from './workbench-browser.mjs';

async function readFile(page) {
  return page.evaluate(async () => {
    const dir = await navigator.storage.getDirectory();
    try { return JSON.parse(await (await (await dir.getFileHandle('rsi-shortcuts.json')).getFile()).text()); }
    catch (error) { if (error.name === 'NotFoundError') return null; throw error; }
  });
}

async function verifyOpeningRead(browser, service) {
  const context = await browser.newContext({locale:'en',ignoreHTTPSErrors:true});
  try {
    const writer = await context.newPage();
    await connectWithDeviceReceipt(writer, service.origin, service.register('shortcut opening read'));
    await writer.locator('textarea[name="prompt"]').press('Control+/');
    const binding = writer.locator('[data-shortcut="new-session"]');
    await binding.click();
    await writer.keyboard.press('Control+Alt+x');
    await binding.locator('kbd').filter({hasText:'X'}).waitFor();

    const reader = await context.newPage();
    await reader.addInitScript(() => {
      const request = LockManager.prototype.request;
      window.shortcutLocks = 0;
      LockManager.prototype.request = function(name,...args) {
        if (name === 'rsi-shortcuts.json') window.shortcutLocks++;
        return request.call(this,name,...args);
      };
      const text = File.prototype.text;
      File.prototype.text = async function() {
        const snapshot = await text.call(this);
        if (this.name === 'rsi-shortcuts.json' && !window.releaseShortcutRead) {
          await new Promise(resolve => { window.releaseShortcutRead = resolve; });
        }
        return snapshot;
      };
    });
    await reader.goto(service.origin+'/document/');
    await reader.waitForFunction(() => !!window.releaseShortcutRead);
    const openingLocks = await reader.evaluate(() => window.shortcutLocks);
    assert.equal(openingLocks, 0, 'an initial file read blocked other windows on the shortcut lock');
    const desktop = reader.viewportSize();
    await reader.setViewportSize({width:390, height:844});
    const navigation = reader.locator('#rsi-navigation');
    await reader.locator('main [data-action="toggle-navigation"]:visible').click();
    assert(await navigation.isVisible());
    await reader.keyboard.press('Control+/');
    assert.equal(await reader.locator('dialog.rsi-shortcuts[open]').count(), 0);
    await reader.keyboard.press('Escape');
    assert(await navigation.isHidden(), 'fixed Escape should dismiss the drawer during the opening read');
    await reader.setViewportSize(desktop);
    await binding.click();
    await writer.keyboard.press('Control+Alt+y');
    await binding.locator('kbd').filter({hasText:'Y'}).waitFor();
    await reader.locator('[data-action="new-session"][aria-keyshortcuts="Control+Alt+Y"]').waitFor({state:'attached'});
    await reader.evaluate(() => window.releaseShortcutRead());
    await reader.locator('textarea[name="prompt"]').press('Control+/');
    await reader.locator('[data-shortcut="new-session"] kbd').filter({hasText:'Y'}).waitFor();
    const committed = (await readFile(writer))['new-session'];
    assert.equal(committed,'Mod+Alt+KeyY');
    return {openingLocks, committed};
  } finally { await context.close(); }
}

const report = process.env.RSI_WEB_REPORT;
await mkdir(report,{recursive:true});
let service,browser;
try {
  service = await startService({binary:paired.binary,assets:paired.assets,report});
  browser = await chromium.launch(launchBrowserOptions());
  const openingRead = await verifyOpeningRead(browser, service);
  const results = [];
  for (const [locale,width] of [['en',1440],['zh-CN',390]]) {
    const context = await browser.newContext({locale,viewport:{width,height:900},hasTouch:width < 768,ignoreHTTPSErrors:true});
    try {
      const page = await context.newPage();
      await connectWithDeviceReceipt(page,service.origin,service.register('shortcuts '+locale));
      const prompt = page.locator('textarea[name="prompt"]');
      await prompt.focus();
      await page.keyboard.press('Control+/');
      const title = locale === 'en' ? 'Keyboard shortcuts' : '键盘快捷键';
      const dialog = page.getByRole('dialog',{name:title,exact:true});
      await dialog.waitFor({timeout:5000});
      const resetAll = dialog.getByRole('button',{name:locale==='en'?'Restore all defaults':'还原全部默认快捷键',exact:true});
      const confirmation = page.getByRole('dialog',{name:locale==='en'?'Restore default shortcuts?':'还原默认快捷键？',exact:true});
      const cancel = confirmation.getByRole('button',{name:locale==='en'?'Cancel':'取消',exact:true});
      const confirm = confirmation.getByRole('button',{name:locale==='en'?'Restore':'还原',exact:true});
      assert(await resetAll.isDisabled({timeout:3000}));
      const commands = await dialog.locator('dt').allTextContents();
      assert(commands.includes(locale === 'en' ? 'Search conversations' : '搜索会话'));
      for (const [id,keys] of [['search-history',['Ctrl','Alt','K']],['toggle-left',['Ctrl','Alt','B']],['toggle-right',['Ctrl','Shift','B']]]) {
        assert.deepEqual(await dialog.locator(`[data-shortcut="${id}"] kbd`).allTextContents(),keys,id);
      }
      assert.deepEqual(await dialog.locator('[data-shortcut="fork-session"] kbd').allTextContents(),['Ctrl','Shift','F']);
      assert(await dialog.getByText('Ctrl',{exact:true}).first().isVisible());
      assert(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth));
      await page.screenshot({path:join(report,locale+'-shortcuts.png')});
      const filter = dialog.getByRole('searchbox', {name:locale==='en'?'Search shortcuts':'搜索快捷键'});
      assert(await filter.evaluate(el=>el===document.activeElement));
      const visibleCommands = dialog.locator('dt:visible');
      await page.setViewportSize({width:390,height:900});
      for (const [id,alias] of [['toggle-left',locale==='en'?'workspace sidebar':'工作区侧栏'],['toggle-right',locale==='en'?'inspector':'检查器']]) {
        const keys = dialog.locator('[data-shortcut="'+id+'"]');
        assert(await keys.evaluate(button => {
          const key = button.getBoundingClientRect();
          const pencil = button.parentElement.querySelector('.rsi-icon').getBoundingClientRect();
          return pencil.top >= key.top && pencil.bottom <= key.bottom;
        }),id+' pencil and keys share one line');
        await filter.fill(alias);
        assert.equal(await visibleCommands.count(),1);
        assert(await keys.isVisible());
        await filter.fill('');
      }
      await page.setViewportSize({width,height:900});
      await filter.fill('ctrl+alt+k');
      assert.deepEqual(await visibleCommands.allTextContents(),[locale==='en'?'Search conversations':'搜索会话']);
      const label = await visibleCommands.boundingBox();
      const x = label.x + 2, y = label.y + label.height / 2;
      if (width < 768) await page.touchscreen.tap(x,y);
      else await page.mouse.click(x,y);
      const recorder = dialog.locator('[data-shortcut="search-history"]');
      assert.equal(await recorder.getAttribute('aria-pressed'),'true','choosing the command label starts recording');
      assert(await recorder.evaluate(el=>el===document.activeElement));
      await page.keyboard.press('Escape');
      assert.equal(await recorder.getAttribute('aria-pressed'),'false');
      await filter.fill(locale==='en'?'send':'发送');
      assert.deepEqual(await visibleCommands.allTextContents(),[commands.find(command => command.includes(locale==='en'?'Send':'发送'))]);
      await filter.fill('zz-unmatched');
      await dialog.getByText(locale==='en'?'No matching shortcuts':'没有匹配的快捷键',{exact:true}).waitFor();
      await dialog.getByRole('button',{name:locale==='en'?'Clear search':'清空搜索'}).click();
      assert.deepEqual(await visibleCommands.allTextContents(),commands);
      assert(await filter.evaluate(el=>el===document.activeElement));
      await page.keyboard.press('Escape');
      await dialog.waitFor({state:'detached'});
      assert(await prompt.evaluate(el=>el===document.activeElement));
      const sidebar = page.locator('#rsi-navigation');
      const collapsed = () => sidebar.evaluate(el => el.hidden || el.classList.contains('is-rail'));
      const initiallyCollapsed = await collapsed();
      await page.keyboard.press('Control+Alt+b');
      assert.equal(await collapsed(),!initiallyCollapsed);
      await page.keyboard.press('Control+Alt+b');
      assert.equal(await collapsed(),initiallyCollapsed);
      await prompt.focus();
      await page.keyboard.press('Control+Shift+b');
      await page.locator('#rsi-inspector').waitFor();
      await page.keyboard.press('Control+Shift+b');
      await page.locator('#rsi-inspector').waitFor({state:'hidden'});
      await prompt.focus();
      await page.keyboard.press('Control+Alt+o');
      const picker = page.locator('dialog.rsi-workspace-picker[open]');
      await picker.locator('input[name="directory"]').waitFor();
      await page.keyboard.press('Escape');
      await picker.waitFor({state:'detached'});
      await prompt.focus();
      await page.keyboard.press('Control+Alt+,');
      await page.getByRole('tabpanel', {name:locale === 'en' ? 'General' : '通用设置'}).waitFor();
      const opener = page.getByRole('button',{name:locale==='en'?'Edit shortcuts':'编辑快捷键',exact:true});
      assert.equal(await opener.getAttribute('aria-keyshortcuts'),'Control+/');
      await opener.focus();
      await page.screenshot({path:join(report,locale+'-shortcut-setting.png')});
      await page.keyboard.press('Control+/');
      await dialog.waitFor();
      await page.keyboard.press('Control+/');
      await dialog.waitFor({state:'detached'});
      assert(await opener.evaluate(el=>el===document.activeElement));
      await opener.click();
      await dialog.getByRole('button',{name:locale==='en'?'Close':'关闭',exact:true}).click();
      await dialog.waitFor({state:'detached'});
      assert(await opener.evaluate(el=>el===document.activeElement));
      await opener.click();
      const referenceBinding = dialog.locator('[data-shortcut="keyboard-shortcuts"]');
      assert.equal(await readFile(page),null);
      await referenceBinding.click();
      await page.keyboard.press('Control+Alt+h');
      await page.waitForFunction(() => document.querySelector('[aria-keyshortcuts="Control+Alt+H"]'));
      await page.keyboard.press('Control+Alt+h');
      await dialog.waitFor({state:'detached'});
      await page.keyboard.press('Control+Alt+h');
      await referenceBinding.click();
      await referenceBinding.press('Tab');
      await dialog.getByRole('button',{name:locale==='en'?'Remove shortcut':'移除快捷键',exact:true}).click();
      await page.waitForFunction(() => !document.querySelector('[aria-keyshortcuts="Control+Alt+H"]'));
      assert.equal(await page.locator('#rsi-edit-shortcuts').getAttribute('title'),null);
      await dialog.locator('[data-reset-shortcut="keyboard-shortcuts"]').click();
      await page.waitForFunction(() => document.querySelector('[aria-keyshortcuts="Control+/"]'));
      const search = dialog.locator('[data-shortcut="search-history"]');
      const stored = async () => (await readFile(page))?.['search-history'] ?? null;
      assert.deepEqual(await readFile(page),{});
      assert.equal(await stored(),null);
      await search.click();
      await search.evaluate(button => {
        const key = () => button.dispatchEvent(new KeyboardEvent('keydown', {
          key:'y',code:'KeyY',ctrlKey:true,altKey:true,bubbles:true,cancelable:true,
        }));
        button.dispatchEvent(new CompositionEvent('compositionstart',{bubbles:true}));
        key();
        button.dispatchEvent(new CompositionEvent('compositionend',{bubbles:true}));
        key();
      });
      assert.equal(await search.getAttribute('aria-pressed'),'true');
      assert.equal(await stored(),null);
      await page.keyboard.press('Control+Alt+b');
      await dialog.getByRole('status').filter({hasText:locale==='en'?'Another command':'其他命令'}).waitFor();
      assert.equal(await stored(),null);
      assert.equal(await search.getAttribute('aria-pressed'),'true','a conflicting chord should leave the recorder active');
      assert(await search.evaluate(el => el === document.activeElement));
      await page.screenshot({path:join(report,locale+'-shortcut-conflict.png')});
      const peer = await context.newPage();
      await peer.goto(service.origin+'/document/');
      await peer.locator('textarea[name="prompt"]').focus();
      await peer.keyboard.press('Control+/');
      const peerDialog = peer.getByRole('dialog',{name:title,exact:true});
      await peerDialog.locator('[data-shortcut="search-history"]').click();
      await page.keyboard.press('Control+Alt+y');
      await dialog.getByRole('status').filter({hasText:locale==='en'?'Shortcut saved':'快捷键已保存'}).waitFor();
      assert.equal(await stored(),'Mod+Alt+KeyY');
      await peerDialog.locator('[data-shortcut="search-history"] kbd').filter({hasText:'Y'}).waitFor();
      await peer.keyboard.press('Control+Alt+u');
      await peerDialog.getByRole('status').filter({hasText:locale==='en'?'another window':'其他窗口'}).waitFor();
      assert.equal(await peerDialog.locator('[data-shortcut="search-history"]').getAttribute('aria-pressed'),'false');
      assert.equal(await stored(),'Mod+Alt+KeyY');
      await page.screenshot({path:join(report,locale+'-custom-shortcut.png')});
      await peer.reload();
      await peer.locator('textarea[name="prompt"]').focus();
      await peer.keyboard.press('Control+Alt+y');
      await peer.locator('dialog.rsi-history-search[open]').waitFor();
      await peer.keyboard.press('Escape');
      await search.click();
      await search.press('Tab');
      const clear = dialog.getByRole('button',{name:locale==='en'?'Remove shortcut':'移除快捷键',exact:true});
      await clear.waitFor({timeout:3000});
      assert(await clear.evaluate(button=>button===document.activeElement));
      await clear.press('Enter');
      const unassigned = locale==='en'?'Unassigned':'未分配';
      await search.filter({hasText:unassigned}).waitFor();
      assert.equal(await stored(),'');
      await page.screenshot({path:join(report,locale+'-unassigned.png')});
      await peer.reload();
      await peer.locator('textarea[name="prompt"]').focus();
      for (const key of ['Control+Alt+y','Control+Alt+k']) {
        await peer.keyboard.press(key);
        assert.equal(await peer.locator('dialog.rsi-history-search[open]').count(),0);
      }
      await peer.keyboard.press('Control+/');
      await peerDialog.locator('[data-shortcut="search-history"]').filter({hasText:unassigned}).waitFor();
      const resetSearch = dialog.locator('[data-reset-shortcut="search-history"]');
      await resetSearch.focus();
      const focusedReset = await resetSearch.elementHandle();
      const beforePeerEdit = await dialog.locator('dl').evaluateHandle(list => [...list.children]);
      await peerDialog.locator('[data-shortcut="toggle-left"]').click();
      await peer.keyboard.press('Control+Alt+k');
      const peerReset = peerDialog.locator('[data-reset-shortcut="toggle-left"]');
      await peerReset.waitFor();
      await dialog.locator('[data-reset-shortcut="toggle-left"]').waitFor();
      const replacedRows = await beforePeerEdit.evaluate(rows => rows.filter(row => !row.isConnected).length);
      assert(await focusedReset.evaluate(button => button === document.activeElement),
        `another window's edit replaced ${replacedRows} rows and lost the focused reset control`);
      assert(replacedRows <= 1, `one changed command replaced ${replacedRows} rows`);
      await resetSearch.press('Enter');
      await dialog.getByRole('status').filter({hasText:locale==='en'?'Another command':'其他命令'}).waitFor();
      assert.equal(await stored(),'');
      await peerReset.click();
      await peerReset.waitFor({state:'detached'});
      await peer.keyboard.press('Escape');
      await dialog.locator('[data-reset-shortcut="search-history"]').click();
      await dialog.locator('[data-reset-shortcut="search-history"]').waitFor({state:'detached'});
      assert.equal(await stored(),null);
      await peer.locator('textarea[name="prompt"]').focus();
      await peer.keyboard.press('Control+Alt+k');
      await peer.locator('dialog.rsi-history-search[open]').waitFor();
      await peer.keyboard.press('Escape');
      await peer.locator('textarea[name="prompt"]').focus();
      await peer.keyboard.press('Control+/');
      await Promise.all([
        dialog.locator('[data-shortcut="toggle-left"]').click(),
        peerDialog.locator('[data-shortcut="toggle-right"]').click(),
      ]);
      await Promise.all([page.keyboard.press('Control+Alt+m'),peer.keyboard.press('Control+Alt+m')]);
      const completed = locale==='en' ? /Shortcut saved|Another command/ : /快捷键已保存|其他命令/;
      const statuses = await Promise.all([dialog,peerDialog].map(async el => {
        const status = el.getByRole('status').filter({hasText:completed});
        await status.waitFor();
        return status.textContent();
      }));
      const overrides = await readFile(page);
      const winners = Object.keys(overrides).filter(id => overrides[id] === 'Mod+Alt+KeyM');
      assert.equal(new Set(statuses).size,2,JSON.stringify({statuses,winners}));
      assert.equal(winners.length,1,JSON.stringify({statuses,winners}));
      await resetAll.click();
      assert(await cancel.evaluate(el=>el===document.activeElement));
      await page.keyboard.press('Escape');
      await confirmation.waitFor({state:'detached'});
      assert.deepEqual(await readFile(page),overrides);
      assert(await resetAll.evaluate(el=>el===document.activeElement));
      await resetAll.click();
      await peerDialog.locator('[data-shortcut="open-settings"]').click();
      await peer.keyboard.press('Control+Alt+u');
      const changedSettings = peerDialog.locator('[data-reset-shortcut="open-settings"]');
      await changedSettings.waitFor();
      await confirm.click();
      await confirmation.waitFor({state:'detached'});
      await dialog.getByRole('status').filter({hasText:locale==='en'?'another window':'其他窗口'}).waitFor();
      assert.deepEqual(await readFile(page),{...overrides,'open-settings':'Mod+Alt+KeyU'});
      await changedSettings.click();
      await changedSettings.waitFor({state:'detached'});
      await peer.close();
      // A previous tab may still expose obsolete preference keys after a reset.
      await page.evaluate(() => localStorage.setItem('rsi.shortcut.search-history','Mod+Alt+KeyZ'));
      await page.reload();
      await page.locator('textarea[name="prompt"]').focus();
      await page.keyboard.press('Control+/');
      await dialog.locator('[data-shortcut="search-history"] kbd').filter({hasText:'K'}).waitFor();
      assert.equal(await page.evaluate(() => localStorage.getItem('rsi.shortcut.search-history')),null);
      assert.deepEqual(await readFile(page),overrides);
      const navigation = [['open-settings',',','s'],['add-workspace','O','u'],['new-session','N','t']];
      for (const [id, defaultKey, key] of navigation) {
        const row = dialog.locator('[data-shortcut="'+id+'"]');
        assert.deepEqual(await row.locator('kbd').allTextContents(),['Ctrl','Alt',defaultKey]);
        await row.click();
        await page.keyboard.press('Control+Alt+'+key);
        await dialog.locator('[data-reset-shortcut="'+id+'"]').waitFor();
      }
      await page.keyboard.press('Escape');
      await prompt.focus();
      await page.keyboard.press('Control+Alt+s');
      await page.locator('[data-settings-tab="models"]:visible').waitFor();
      const fontSize = page.locator('#rsi-setting-fontSize');
      await fontSize.press('Control+Alt+Comma');
      assert.equal(await fontSize.isVisible(),true);
      await fontSize.press('Control+Alt+s');
      await fontSize.waitFor({state:'detached'});
      await prompt.focus();
      await page.keyboard.press('Control+Alt+u');
      await picker.locator('input[name="directory"]').fill(service.workspace);
      await picker.locator('button[type="submit"]').click();
      await picker.waitFor({state:'detached'});
      await prompt.focus();
      await page.keyboard.press('Control+Alt+t');
      if (width < 768) await page.locator('[data-action="toggle-navigation"]:visible').click();
      const newSessionAction = page.locator('[data-action="new-session"]');
      assert.equal(await newSessionAction.getAttribute('aria-keyshortcuts'),'Control+Alt+T');
      assert.equal(await newSessionAction.locator('kbd').textContent(),'Ctrl + Alt + T');
      const selectedDraft = page.locator('.rsi-session-item[aria-current="page"]');
      const session = await selectedDraft.getAttribute('data-session-id',{timeout:5000});
      assert(session);
      assert.equal((await selectedDraft.innerText()).trim(),locale==='en'?'Draft':'草稿');
      await page.keyboard.press('Control+/');
      await resetAll.click();
      await page.screenshot({path:join(report,locale+'-confirm-restore.png')});
      await confirm.click();
      await confirmation.waitFor({state:'detached'});
      assert.deepEqual(await readFile(page),{});
      assert(await resetAll.isDisabled());
      assert(await filter.evaluate(el=>el===document.activeElement));
      const newBinding = dialog.locator('[data-shortcut="new-session"]');
      await newBinding.click();
      await dialog.locator('[data-clear-shortcut="new-session"]').click();
      await newBinding.filter({hasText:unassigned}).waitFor();
      assert.equal(await newSessionAction.getAttribute('aria-keyshortcuts'),null);
      assert.equal(await newSessionAction.getAttribute('title'),locale==='en'?'New Session':'新建会话');
      assert.equal(await newSessionAction.locator('kbd').textContent(),'');
      const restoreNew = dialog.locator('[data-reset-shortcut="new-session"]');
      await restoreNew.click();
      await restoreNew.waitFor({state:'detached'});
      assert.equal(await newSessionAction.getAttribute('aria-keyshortcuts'),'Control+Alt+N');
      await page.keyboard.press('Escape');
      if (width < 768) await page.keyboard.press('Escape');
      await prompt.focus();
      await page.keyboard.press('Control+Shift+f');
      await page.getByRole('alert').filter({hasText:locale==='en'?'no completed turn':'没有已结束的轮次'}).waitFor();
      const originalTitle = 'Rename fixture ' + locale;
      await prompt.fill(originalTitle);
      await page.locator('[data-action="send-prompt"]').click();
      const titleButton = page.locator('#rsi-conversation-heading button');
      await titleButton.filter({hasText:originalTitle}).waitFor();
      await titleButton.click();
      const rename = page.locator('.rsi-rename-session');
      const field = rename.getByRole('textbox');
      await page.waitForFunction(text => {
        const el = document.querySelector('.rsi-rename-session input');
        return el?.value === text && el === document.activeElement && el.selectionEnd-el.selectionStart === text.length;
      }, originalTitle);
      await field.fill('界'.repeat(86));
      await field.press('Enter');
      await rename.getByRole('alert').filter({hasText:'256'}).waitFor();
      assert(await field.isEditable());
      await field.fill('Draft ' + locale);
      await field.dispatchEvent('keydown',{key:'Enter',isComposing:true,bubbles:true});
      assert(await rename.isVisible());
      await page.screenshot({path:join(report,locale+'-rename.png')});
      const concurrent = await context.newPage();
      await concurrent.goto(service.origin+'/document/');
      if (width < 768) await concurrent.locator('[data-action="toggle-navigation"]:visible').click();
      await concurrent.locator('[data-session-id="'+session+'"]').click();
      await concurrent.locator('#rsi-conversation-heading button').filter({hasText:originalTitle}).waitFor();
      await concurrent.locator('textarea[name="prompt"]').focus();
      await concurrent.keyboard.press('Control+Alt+g');
      await concurrent.locator('.rsi-rename-session input:not([readonly])').fill('Peer ' + locale);
      await concurrent.keyboard.press('Enter');
      await concurrent.locator('#rsi-conversation-heading button').filter({hasText:'Peer '+locale}).waitFor();
      await field.press('Enter');
      await rename.getByRole('alert').filter({hasText:locale==='en'?'title changed in another window':'其他窗口已修改名称'}).waitFor();
      assert.equal(await field.inputValue(),'Draft '+locale);
      await rename.getByRole('button',{name:locale==='en'?'Reload current title':'重新载入当前名称'}).click();
      await page.waitForFunction(value => document.querySelector('.rsi-rename-session input')?.value===value,'Peer '+locale);
      const finalTitle = '  独立会话标记 ' + locale + '  ';
      await field.fill(finalTitle);
      await field.press('Enter');
      await titleButton.filter({hasText:finalTitle.trim()}).waitFor();
      await page.reload();
      if (width < 768) await page.locator('[data-action="toggle-navigation"]:visible').click();
      await page.locator('[data-session-id="'+session+'"]').filter({hasText:finalTitle.trim()}).click();
      await titleButton.filter({hasText:finalTitle.trim()}).waitFor();
      const parentAnswer = await page.locator('.rsi-entry-assistant .rsi-entry-body').last().innerText();
      const parentTurn = await page.locator('[data-action="fork-turn"]').last().evaluate(el => el.closest('[data-turn-id]').dataset.turnId);
      await prompt.focus();
      await page.keyboard.press('Control+Shift+f');
      await page.locator('#rsi-conversation-heading').filter({hasText:locale==='en'?/^Draft$/:/^草稿$/}).waitFor();
      if (width < 768) await page.locator('[data-action="toggle-navigation"]:visible').click();
      const fork = await page.locator('.rsi-session-item[aria-current="page"]').getAttribute('data-session-id');
      const {header} = await attachSession(page,fork);
      assert.equal(header.fork_origin.history.parent_session_id,session);
      assert.deepEqual(header.fork_origin.history.point,{kind:'through_turn',turn_id:parentTurn});
      if (width < 768) await page.keyboard.press('Escape');
      const divider = page.getByRole('separator',{name:locale==='en'?'Inherited history above':'以上为继承的历史消息'});
      await divider.waitFor();
      assert.equal(await divider.count(),1);
      assert.equal(await page.locator('.rsi-entry-user .rsi-entry-body').innerText(),originalTitle);
      assert.equal(await page.locator('.rsi-entry-assistant .rsi-entry-body').innerText(),parentAnswer);
      assert.equal(await page.locator('.rsi-entry-assistant [data-action="fork-turn"],.rsi-entry-assistant [aria-pressed]').count(),0);
      await page.screenshot({path:join(report,locale+'-inherited-history.png')});
      await prompt.focus();
      await page.keyboard.press('Control+Alt+n');
      if (width < 768) await page.locator('[data-action="toggle-navigation"]:visible').click();
      await page.waitForFunction(previous => {
        const active = document.querySelector('.rsi-session-item[aria-current="page"]');
        return active?.dataset.sessionId && active.dataset.sessionId !== previous;
      },fork);
      results.push({locale,width,commands,replacedRows,labelInput:width < 768?'touch':'mouse',custom:'Control+Alt+Y',unassignedAfterReload:true,restored:'Control+Alt+K',statuses,winners,navigation,session,fork,parentTurn,rename:{originalTitle,keptDraft:true,persisted:finalTitle.trim()}});
    } finally {await context.close();}
  }
  const migration = await browser.newContext({locale:'en',ignoreHTTPSErrors:true});
  try {
    const page = await migration.newPage();
    await page.goto(service.origin);
    await page.evaluate(() => {
      localStorage.setItem('rsi.shortcut.search-history','Mod+Alt+KeyG');
      localStorage.setItem('rsi.shortcut.toggle-left','');
      localStorage.setItem('rsi.shortcut.toggle-right','Mod+Alt+KeyG');
    });
    await connectWithDeviceReceipt(page,service.origin,service.register('migrate shortcut preferences'));
    await page.locator('textarea[name="prompt"]').focus();
    await page.keyboard.press('Control+Alt+g');
    await page.locator('dialog.rsi-history-search[open]').waitFor();
    assert.deepEqual(await readFile(page),{'search-history':'Mod+Alt+KeyG','toggle-left':'','toggle-right':''});
    assert.deepEqual(await page.evaluate(() => Object.keys(localStorage).filter(k=>k.startsWith('rsi.shortcut.'))),[]);
    await page.evaluate(() => localStorage.setItem('rsi.shortcut.search-history','Mod+Alt+KeyZ'));
    await page.addInitScript(() => {
      const get = Storage.prototype.getItem;
      Storage.prototype.getItem = function(key) {
        if (key.startsWith('rsi.shortcut.')) throw new DOMException('Legacy store unavailable','SecurityError');
        return get.call(this,key);
      };
    });
    await page.reload();
    await page.locator('textarea[name="prompt"]').focus();
    await page.keyboard.press('Control+/');
    await page.locator('[data-shortcut="toggle-left"]').filter({hasText:'Unassigned'}).waitFor();
    await page.locator('[data-shortcut="rename-session"]').filter({hasText:'Unassigned'}).waitFor();
    assert.equal(await page.locator('[data-reset-shortcut="rename-session"]').count(),0);
    await page.locator('[data-reset-shortcut="search-history"]').click();
    await page.locator('[data-shortcut="rename-session"] kbd').filter({hasText:'G'}).waitFor();
    await page.evaluate(async () => {
      const dir = await navigator.storage.getDirectory();
      const file = await dir.getFileHandle('rsi-shortcuts.json');
      const stream = await file.createWritable();
      await stream.write('{');
      await stream.close();
    });
    await page.locator('[data-shortcut="search-history"]').click();
    await page.keyboard.press('Control+Alt+z');
    await page.getByRole('status').filter({hasText:'could not save'}).waitFor();
    assert.equal(await page.locator('[data-shortcut="search-history"]').getAttribute('aria-pressed'),'true');
    assert.equal(await page.evaluate(async () => {
      const dir = await navigator.storage.getDirectory();
      return (await (await dir.getFileHandle('rsi-shortcuts.json')).getFile()).text();
    }),'{');
  } finally {await migration.close();}
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform,openingRead,results},null,2));
} finally {
  try {await browser?.close();} finally {try {await service?.close();} finally {await closePaired();}}
}
