import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { paired, closePaired } from './paired-env.mjs';
import { startService } from './service.mjs';
import { openSidebarSettings, connectWithDeviceReceipt, launchWorkbenchBrowser, writeBrowserResult } from './workbench-browser.mjs';

const isWindows = process.platform === 'win32';
const isMac = process.platform === 'darwin';
const webRestricted = !isWindows && !isMac; // web:linux only admits Mod+/, Mod+Shift+,, Mod+Shift+.

const CHORD_A = webRestricted
  ? { press: 'Control+Shift+Comma', stored: 'Mod+Shift+Comma', aria: 'Control+Shift+,', lastKey: ',' }
  : { press: 'Control+Alt+x', stored: 'Mod+Alt+KeyX', aria: 'Control+Alt+X', lastKey: 'X' };
const CHORD_B = webRestricted
  ? { press: 'Control+Shift+Period', stored: 'Mod+Shift+Period', aria: 'Control+Shift+.', lastKey: '.' }
  : { press: 'Control+Alt+y', stored: 'Mod+Alt+KeyY', aria: 'Control+Alt+Y', lastKey: 'Y' };

async function readFile(page) {
  return page.evaluate(async () => {
    const dir = await navigator.storage.getDirectory();
    try { return JSON.parse(await (await (await dir.getFileHandle('rsi-shortcuts.json')).getFile()).text()); }
    catch (error) { if (error.name === 'NotFoundError') return null; throw error; }
  });
}

// A mounted composer can precede the first OPFS lookup. Each new context
// here starts without overrides, as does the peer before its first edit.
async function freshPage(context) {
  const page = await context.newPage();
  await page.addInitScript(() => {
    const get = FileSystemDirectoryHandle.prototype.getFileHandle;
    FileSystemDirectoryHandle.prototype.getFileHandle = async function(name, options) {
      try { return await get.call(this, name, options); }
      catch (error) {
        if (name === 'rsi-shortcuts.json' && error.name === 'NotFoundError') {
          FileSystemDirectoryHandle.prototype.getFileHandle = get;
          window.noShortcutFile = true;
        }
        throw error;
      }
    };
  });
  return page;
}

async function openShortcuts(page) {
  await page.waitForFunction(() => window.noShortcutFile);
  await page.locator('textarea[name="prompt"]').press('Control+/');
}

async function verifyOpeningRead(browser, service) {
  const context = await browser.newContext({ locale: 'en', ignoreHTTPSErrors: true });
  try {
    const writer = await freshPage(context);
    await connectWithDeviceReceipt(writer, service.origin, service.register('shortcut opening read'));
    await openShortcuts(writer);
    const binding = writer.locator('[data-shortcut="new-session"]');
    await binding.click();
    await writer.keyboard.press(CHORD_A.press);
    await binding.locator('kbd').filter({ hasText: CHORD_A.lastKey }).waitFor();

    const reader = await context.newPage();
    await reader.addInitScript(binding => {
      localStorage.setItem('rsi.shortcut.new-session', binding);
      const request = LockManager.prototype.request;
      window.shortcutLocks = 0;
      LockManager.prototype.request = function(name, ...args) {
        if (name === 'rsi-shortcuts.json') window.shortcutLocks++;
        return request.call(this, name, ...args);
      };
      const text = File.prototype.text;
      File.prototype.text = async function() {
        const snapshot = await text.call(this);
        if (this.name === 'rsi-shortcuts.json' && !window.releaseShortcutRead) {
          await new Promise(resolve => { window.releaseShortcutRead = resolve; });
        }
        return snapshot;
      };
    }, CHORD_A.stored);
    await reader.goto(service.origin + '/document/');
    await reader.waitForFunction(() => !!window.releaseShortcutRead);
    const openingLocks = await reader.evaluate(() => window.shortcutLocks);
    assert.equal(openingLocks, 0, 'an initial file read blocked other windows on the shortcut lock');
    const desktop = reader.viewportSize();
    await reader.setViewportSize({ width: 390, height: 844 });
    const navigation = reader.locator('#rsi-navigation');
    await reader.locator('main [data-action="toggle-navigation"]:visible').click();
    assert(await navigation.isVisible());
    await reader.keyboard.press('Control+/');
    assert.equal(await reader.locator('dialog.rsi-shortcuts[open]').count(), 0);
    await reader.keyboard.press('Escape');
    assert(await navigation.isHidden(), 'fixed Escape should dismiss the drawer during the opening read');
    await reader.setViewportSize(desktop);
    await binding.click();
    await writer.keyboard.press(CHORD_B.press);
    await binding.locator('kbd').filter({ hasText: CHORD_B.lastKey }).waitFor();
    await reader.locator(`[data-action="new-session"][aria-keyshortcuts="${CHORD_B.aria}"]`).waitFor({ state: 'attached' });
    await reader.evaluate(() => window.releaseShortcutRead());
    await reader.locator('textarea[name="prompt"]').press('Control+/');
    await reader.locator('[data-shortcut="new-session"] kbd').filter({ hasText: CHORD_B.lastKey }).waitFor();
    const committed = (await readFile(writer))['new-session'];
    assert.equal(committed, CHORD_B.stored);
    // Hold a page restoration across the peer's removal of the last override.
    await reader.evaluate(() => {
      window.releaseShortcutRead = undefined;
      window.dispatchEvent(new PageTransitionEvent('pageshow', {persisted:true}));
    });
    await reader.waitForFunction(() => !!window.releaseShortcutRead);
    const readerLocks = await reader.evaluate(() => window.shortcutLocks);
    assert.equal(readerLocks, 0, 'refreshing a shortcut must not block a writer');
    await writer.locator('[data-reset-shortcut="new-session"]').click();
    const peerReset = reader.locator('[data-reset-shortcut="new-session"]');
    await peerReset.waitFor({state:'detached'});
    await reader.evaluate(async () => {
      window.releaseShortcutRead();
      await new Promise(requestAnimationFrame);
    });
    assert.equal(await peerReset.count(), 0);
    assert.equal(await readFile(writer), null);
    assert.equal(await reader.evaluate(() => localStorage.getItem('rsi.shortcut.new-session')), CHORD_A.stored);
    return { openingLocks, readerLocks, committed };
  } finally { await context.close(); }
}

const report = process.env.RSI_WEB_REPORT;
await mkdir(report, { recursive: true });
let service, browser;
try {
  service = await startService({ binary: paired.binary, assets: paired.assets, report });
  browser = await launchWorkbenchBrowser();
  const openingRead = await verifyOpeningRead(browser, service);
  const results = [];
  for (const [locale, width] of [['en', 1440], ['zh-CN', 390]]) {
    const context = await browser.newContext({ locale, viewport: { width, height: 900 }, hasTouch: width < 768, ignoreHTTPSErrors: true });
    try {
      const page = await freshPage(context);
      await connectWithDeviceReceipt(page, service.origin, service.register('shortcuts ' + locale));
      const prompt = page.locator('textarea[name="prompt"]');
      await openShortcuts(page);
      const title = locale === 'en' ? 'Keyboard shortcuts' : '快捷键';
      const dialog = page.getByRole('dialog', { name: title, exact: true });
      await dialog.waitFor({ timeout: 5000 });
      const resetAll = dialog.getByRole('button', { name: locale === 'en' ? 'Restore all defaults' : '恢复全部默认', exact: true });
      const confirmation = page.getByRole('dialog', { name: locale === 'en' ? 'Restore all default shortcuts?' : '恢复全部默认快捷键？', exact: true });
      const cancel = confirmation.getByRole('button', { name: locale === 'en' ? 'Cancel' : '取消', exact: true });
      const confirm = confirmation.getByRole('button', { name: locale === 'en' ? 'Restore default' : '恢复默认', exact: true });
      const unassigned = locale === 'en' ? 'No shortcut' : '暂无快捷键';
      assert(await resetAll.isDisabled({ timeout: 3000 }));
      // Verify 4 semantic group sections exist (application aria-only, input + menus visible, approval hidden when empty).
      assert.equal(await dialog.locator('section[data-shortcut-group="application"] h3').count(), 0);
      assert(await dialog.locator('section[data-shortcut-group="input"] h3').isVisible());
      assert(await dialog.locator('section[data-shortcut-group="menus"] h3').isVisible());
      assert(await dialog.locator('section[data-shortcut-group="approval"]').isHidden());

      const commands = await dialog.locator('.rsi-shortcut-label').allTextContents();
      assert(commands.includes(locale === 'en' ? 'Open locally' : '在本地打开'));
      assert(commands.includes(locale === 'en' ? 'Search sessions' : '搜索会话'));
      assert.deepEqual(await dialog.locator('[data-shortcut="keyboard-shortcuts"] kbd').allTextContents(), ['Ctrl', '/']);
      if (webRestricted) {
        for (const id of ['search-history', 'sidebar.left.toggle', 'sidebar.right.toggle', 'fork-session', 'open-locally']) {
          assert.equal((await dialog.locator(`[data-shortcut="${id}"]`).textContent()).trim(), unassigned, id);
        }
      } else {
        for (const [id, keys] of [['search-history', ['Ctrl', 'Alt', 'K']], ['sidebar.left.toggle', ['Ctrl', 'Alt', 'B']], ['sidebar.right.toggle', ['Ctrl', 'Shift', 'B']], ['fork-session', ['Ctrl', 'Shift', 'F']], ['open-locally', ['Ctrl', 'Shift', 'O']]]) {
          assert.deepEqual(await dialog.locator(`[data-shortcut="${id}"] kbd`).allTextContents(), keys, id);
        }
      }
      assert(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth));
      await page.screenshot({ path: join(report, locale + '-shortcuts.png') });
      const filter = dialog.getByRole('searchbox', { name: locale === 'en' ? 'Search shortcuts' : '搜索快捷键' });
      assert(await filter.evaluate(el => el === document.activeElement), await page.evaluate(() => {
        const el = document.activeElement;
        const dlg = document.querySelector('dialog.rsi-shortcuts');
        const q = dlg?.querySelector('input[role="searchbox"]');
        return `expected search filter focus, got ${el ? `${el.tagName}#${el.id}.${el.className}` : 'null'} (hasFocus=${document.hasFocus()}, dlgOpen=${dlg?.open}, qConn=${q?.isConnected}, qMatchFocus=${q?.matches(':focus')}, status=${dlg?.querySelector('.rsi-shortcut-status')?.textContent}, modals=${[...document.querySelectorAll('dialog[open]')].map(d => d.className).join(',')})`;
      }));
      const visibleCommands = dialog.locator('.rsi-shortcut-label:visible');

      await page.setViewportSize({ width: 390, height: 900 });
      for (const [id, alias] of [['sidebar.left.toggle', locale === 'en' ? 'workspace sidebar' : '工作区侧栏'], ['sidebar.right.toggle', locale === 'en' ? 'inspector' : '检查器'], ['open-locally', locale === 'en' ? 'open in app' : '使用应用打开']]) {
        const keys = dialog.locator('[data-shortcut="' + id + '"]');
        assert(await keys.evaluate(button => {
          const key = button.getBoundingClientRect();
          const pencil = button.parentElement.querySelector('.rsi-shortcut-edit-icon').getBoundingClientRect();
          return pencil.top >= key.top - 1 && pencil.bottom <= key.bottom + 1;
        }), id + ' pencil and keys share one line');
        await filter.fill(alias);
        assert.equal(await visibleCommands.count(), 1);
        assert(await keys.isVisible());
        await filter.fill('');
      }
      await page.setViewportSize({ width, height: 900 });
      await filter.fill(locale === 'en' ? 'Search sessions' : '搜索会话');
      assert.deepEqual(await visibleCommands.allTextContents(), [locale === 'en' ? 'Search sessions' : '搜索会话']);
      const label = await visibleCommands.boundingBox();
      const x = label.x + 2, y = label.y + label.height / 2;
      if (width < 768) await page.touchscreen.tap(x, y);
      else await page.mouse.click(x, y);
      const recorder = dialog.locator('[data-shortcut="search-history"]');
      assert.equal(await recorder.getAttribute('aria-pressed'), 'true', 'choosing the command label starts recording');
      assert(await recorder.evaluate(el => el === document.activeElement));
      await page.keyboard.press('Escape');
      assert.equal(await recorder.getAttribute('aria-pressed'), 'false');

      await filter.fill('zz-unmatched');
      await dialog.getByText(locale === 'en' ? 'No matching shortcuts' : '没有匹配的快捷键', { exact: true }).waitFor();
      assert(await dialog.locator('section[data-shortcut-group="application"]').isHidden());
      await dialog.getByRole('button', { name: locale === 'en' ? 'Clear search' : '清空搜索' }).click();
      assert.deepEqual(await visibleCommands.allTextContents(), commands);
      assert(await filter.evaluate(el => el === document.activeElement), await page.evaluate(() => {
        const el = document.activeElement;
        const dlg = document.querySelector('dialog.rsi-shortcuts');
        const q = dlg?.querySelector('input[role="searchbox"]');
        return `expected search filter focus, got ${el ? `${el.tagName}#${el.id}.${el.className}` : 'null'} (hasFocus=${document.hasFocus()}, dlgOpen=${dlg?.open}, qConn=${q?.isConnected}, qMatchFocus=${q?.matches(':focus')}, status=${dlg?.querySelector('.rsi-shortcut-status')?.textContent}, modals=${[...document.querySelectorAll('dialog[open]')].map(d => d.className).join(',')})`;
      }));
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'detached' });
      assert(await prompt.evaluate(el => el === document.activeElement));

      // Open Settings via ordinary button and test shortcut dialog overlay from Settings.
      if (width < 768) await page.locator('[data-action="toggle-navigation"]:visible').click();
      await openSidebarSettings(page);
      await page.getByRole('tabpanel', { name: locale === 'en' ? 'General' : '通用设置' }).waitFor();
      const opener = page.getByRole('button', { name: locale === 'en' ? 'Edit shortcuts' : '编辑快捷键', exact: true });
      assert.equal(await opener.getAttribute('aria-keyshortcuts'), 'Control+/');
      await opener.focus();
      await page.keyboard.press('Control+/');
      await dialog.waitFor();
      await page.keyboard.press('Control+/');
      await dialog.waitFor({ state: 'detached' });
      assert(await opener.evaluate(el => el === document.activeElement));
      await opener.click();
      await dialog.getByRole('button', { name: locale === 'en' ? 'Close keyboard shortcuts' : '关闭快捷键', exact: true }).click();
      await dialog.waitFor({ state: 'detached' });
      assert(await opener.evaluate(el => el === document.activeElement));
      await opener.click();

      // Fresh workbench has no OPFS shortcut file yet.
      assert.equal(await readFile(page), null);
      const search = dialog.locator('[data-shortcut="search-history"]');
      const stored = async () => (await readFile(page))?.['search-history'] ?? null;

      await search.click();
      // Composition keys are ignored during recording.
      await search.evaluate(button => {
        const key = () => button.dispatchEvent(new KeyboardEvent('keydown', {
          key: ',', code: 'Comma', ctrlKey: true, shiftKey: true, bubbles: true, cancelable: true,
        }));
        button.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
        key();
        button.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
        key();
      });
      assert.equal(await search.getAttribute('aria-pressed'), 'true');
      assert.equal(await stored(), null);

      // Platform-unsupported chord on web:linux is rejected while keeping recorder focused.
      if (webRestricted) {
        await page.keyboard.press('Control+Alt+b');
        await dialog.locator('.rsi-shortcut-status').filter({ hasText: locale === 'en' ? 'does not support' : '暂不支持该组合' }).waitFor();
        assert.equal(await stored(), null);
        assert.equal(await search.getAttribute('aria-pressed'), 'true');
      }

      // Conflict against Control+/ keeps recorder active and names conflicting command.
      await page.keyboard.press('Control+/');
      await dialog.locator('.rsi-shortcut-status').filter({ hasText: locale === 'en' ? 'Already used by' : '已被' }).waitFor();
      assert.equal(await stored(), null);
      assert.equal(await search.getAttribute('aria-pressed'), 'true');
      assert(await search.evaluate(el => el === document.activeElement));

      // Cross-window OPFS sync + stale peer edit rejection.
      const peer = await freshPage(context);
      await peer.goto(service.origin + '/document/');
      await openShortcuts(peer);
      const peerDialog = peer.getByRole('dialog', { name: title, exact: true });
      await peerDialog.locator('[data-shortcut="search-history"]').click();
      await page.keyboard.press(CHORD_A.press);
      await dialog.locator('.rsi-shortcut-status').filter({ hasText: locale === 'en' ? 'Modified' : '已修改' }).waitFor();
      assert.equal(await stored(), CHORD_A.stored);
      // Peer is still in inline recording mode; submitting its stale edit detects the concurrent change and exits recording to show the peer's binding.
      await peer.keyboard.press(CHORD_B.press);
      await peerDialog.locator('.rsi-shortcut-status').filter({ hasText: locale === 'en' ? 'another window' : '其他窗口' }).waitFor();
      assert.equal(await peerDialog.locator('[data-shortcut="search-history"]').getAttribute('aria-pressed'), 'false');
      await peerDialog.locator('[data-shortcut="search-history"] kbd').filter({ hasText: CHORD_A.lastKey }).waitFor();
      assert.equal(await stored(), CHORD_A.stored);

      // Reload peer and verify saved binding triggers history search.
      await peer.reload();
      if (width < 768) await peer.locator('main [data-action="toggle-navigation"]:visible').click();
      await peer.locator(`[data-action="search-history"][aria-keyshortcuts="${CHORD_A.aria}"]`).waitFor();
      if (width < 768) await peer.keyboard.press('Escape');
      await peer.locator('textarea[name="prompt"]').press(CHORD_A.press);
      await peer.locator('search.rsi-history-search').waitFor();
      await peer.keyboard.press('Escape');

      // Remove binding + verify inline controls + Reset All confirmation modal Cancel focus.
      await search.click();
      const clear = dialog.locator('[data-clear-shortcut="search-history"]');
      await clear.waitFor({ timeout: 3000 });
      await clear.click();
      await search.filter({ hasText: unassigned }).waitFor();
      await dialog.locator('[data-shortcut="sidebar.left.toggle"]').click();
      await page.keyboard.press(CHORD_B.press);
      await dialog.locator('[data-reset-shortcut="sidebar.left.toggle"]').waitFor();
      await resetAll.click();
      assert(await cancel.evaluate(el => el === document.activeElement), 'Cancel must receive initial focus');
      await page.keyboard.press('Escape');
      await confirmation.waitFor({ state: 'detached' });
      assert(await resetAll.evaluate(el => el === document.activeElement));
      await resetAll.click();
      await confirm.click();
      await confirmation.waitFor({ state: 'detached' });
      assert.equal(await readFile(page), null);
      assert(await resetAll.isDisabled());
      assert(await filter.evaluate(el => el === document.activeElement), await page.evaluate(() => {
        const el = document.activeElement;
        const dlg = document.querySelector('dialog.rsi-shortcuts');
        const q = dlg?.querySelector('input[role="searchbox"]');
        return `expected search filter focus, got ${el ? `${el.tagName}#${el.id}.${el.className}` : 'null'} (hasFocus=${document.hasFocus()}, dlgOpen=${dlg?.open}, qConn=${q?.isConnected}, qMatchFocus=${q?.matches(':focus')}, status=${dlg?.querySelector('.rsi-shortcut-status')?.textContent}, modals=${[...document.querySelectorAll('dialog[open]')].map(d => d.className).join(',')})`;
      }));
      await peer.close();

      results.push({ locale, width, webRestricted, commandsCount: commands.length });
    } finally { await context.close(); }
  }

  // Corrupt OPFS file is preserved on failed save.
  const corrupt = await browser.newContext({ locale: 'en', ignoreHTTPSErrors: true });
  try {
    const page = await freshPage(corrupt);
    await connectWithDeviceReceipt(page, service.origin, service.register('corrupt shortcut file'));
    await page.waitForFunction(() => window.noShortcutFile);
    await page.evaluate(async () => {
      const dir = await navigator.storage.getDirectory();
      const file = await dir.getFileHandle('rsi-shortcuts.json', { create: true });
      const stream = await file.createWritable();
      await stream.write('{');
      await stream.close();
    });
    await page.locator('textarea[name="prompt"]').press('Control+/');
    await page.locator('[data-shortcut="search-history"]').click();
    await page.keyboard.press(CHORD_A.press);
    await page.locator('.rsi-shortcut-status').filter({ hasText: 'Could not save' }).waitFor();
    assert.equal(await page.locator('[data-shortcut="search-history"]').getAttribute('aria-pressed'), 'true');
    assert.equal(await page.evaluate(async () => {
      const dir = await navigator.storage.getDirectory();
      return (await (await dir.getFileHandle('rsi-shortcuts.json')).getFile()).text();
    }), '{');
  } finally { await corrupt.close(); }

  await writeBrowserResult(join(report, 'result.json'), browser, {
    platform: process.platform, openingRead, results,
  });
} finally {
  try { await browser?.close(); } finally { try { await service?.close(); } finally { await closePaired(); } }
}
