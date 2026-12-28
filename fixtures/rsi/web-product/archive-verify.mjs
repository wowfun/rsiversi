import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {paired, closePaired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithDeviceReceipt, connectWithLocalLaunch, launchWorkbenchBrowser, writeBrowserResult, protocols, fixtureDefaultWorkspace, rsiApi} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
const results = [];
const archiveChord = process.platform === 'linux' ? 'Control+Shift+Comma' : 'Control+Alt+a';
async function showFlatSessions(page, id) {
  await page.locator('[data-action="session-view-options"]').click();
  await page.locator('[data-action="group-flat"]').click();
  await page.locator('.rsi-session-scroll[data-group-mode="flat"]').waitFor();
  const selected = page.locator('.rsi-session-flat-row [aria-current="page"]');
  assert.equal(await selected.getAttribute('data-session-id'), id);
}

async function configureArchive(page) {
  if (process.platform !== 'linux') return;
  await page.locator('[data-composer-input]').focus();
  await page.keyboard.press('Control+/');
  const binding = page.locator('dialog.rsi-shortcuts[open] [data-shortcut="archive-session"]');
  await binding.click();
  await page.keyboard.press(archiveChord);
  await binding.locator('kbd').filter({hasText:','}).waitFor();
  await page.keyboard.press('Escape');
  await binding.waitFor({state:'hidden'});
}
async function checkRowTargets(pinned, touch) {
  if (!touch) await pinned.focus();
  const targets = await pinned.evaluate(pin => Array.from(pin.parentElement.querySelectorAll("button")).filter(el => el.getClientRects().length).map(el => {
    const {x, y, width, height} = el.getBoundingClientRect();
    const cx = x + width / 2, cy = y + height / 2;
    const icon = el.querySelector("svg")?.getBoundingClientRect();
    const centered = icon && Math.abs(icon.x + icon.width / 2 - cx) < 1 && Math.abs(icon.y + icon.height / 2 - cy) < 1;
    return {action:el.dataset.action ?? el.dataset.factory, x, width, height, centered, hit:el.contains(document.elementFromPoint(cx, cy))};
  }));
  assert.deepEqual(targets.map(t => t.action), touch
    ? [undefined,"contextMenu.button","pin-session"]
    : [undefined,"contextMenu.button","archive-session","pin-session"]);
  for (const [index, target] of targets.entries()) {
    const {x, width, height, centered, hit} = target;
    assert(hit && (!touch || (width >= 44 && height >= 44)), JSON.stringify(target));
    if (index) {
      assert(centered, JSON.stringify(target));
      assert(x >= targets[index - 1].x + targets[index - 1].width);
    }
  }
}

const browser = await launchWorkbenchBrowser();
try {
  for (const [locale, width, height] of [['en', 1440, 900], ['zh-CN', 390, 844]]) {
    const directory = join(report, locale);
    await mkdir(directory, {recursive:true});
    const service = await startService({defaultWorkspace:true, binary:paired.binary, assets:paired.assets, report:directory, localWeb:true});
    const context = await browser.newContext({locale, viewport:{width, height}, hasTouch:width === 390, ignoreHTTPSErrors:true});
    try {
      const page = await context.newPage();
      await connectWithLocalLaunch(page, service.launchUrl);
      await fixtureDefaultWorkspace(page, service.home);
      const input = page.locator('[data-composer-input]');
      let title = 'Archive fixture ' + locale;
      await configureArchive(page);
      await input.fill(title);
      await page.locator('[data-action="send-prompt"]').click();
      await page.locator('#rsi-conversation-heading button').filter({hasText:title}).waitFor();
      await page.locator('[data-action="fork-turn"]').first().waitFor();
      const navigation = page.locator('[data-action="toggle-navigation"]:visible');
      if (width === 390) await navigation.click();
      const session = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
      const query = async archived => {
        const response = await rsiApi(page, protocols.navigation, 'navigation', 'query', 6, 'read', {
          filter:{query:'', archived, workspace:{kind:'all'}}, after:null,
        });
        assert.equal(response.status, 200);
        assert.equal(response.body.can_archive, true);
        return response.body.entries.some(row => row.session === session);
      };
      assert(await query(false));
      const row = page.locator('.rsi-session-item.is-active');
      await row.press('Shift+F10');
      const menu = page.locator('.rsi-context-menu:visible');
      await menu.waitFor({timeout:5000});
      assert.equal(await menu.locator('[data-menu-action="archive"]').count(), 1);
      await page.screenshot({path:join(directory, 'session-menu.png')});
      await menu.locator('[data-menu-action="rename"]').click();
      const rename = page.locator('.rsi-rename-session');
      const name = rename.locator('input:read-write');
      await name.waitFor({timeout:5000});
      assert.equal(await name.inputValue(),title);
      title += width === 390 ? ' 已改名' : ' renamed';
      await name.fill(title);
      await name.press('Enter');
      await rename.waitFor({state:'detached',timeout:5000});
      await row.filter({hasText:title}).waitFor({timeout:5000});
      const pin = page.locator(`[data-pin-session="${session}"]`);
      const rowMenu = row.locator('..').locator('[data-factory="contextMenu.button"]');
      if (width === 390) {
        await rowMenu.tap();
        await menu.locator('[data-menu-action="pin"]').tap();
      } else {
        await pin.focus();
        await pin.press('Enter');
      }
      const pinned = page.locator(`[data-pin-session="${session}"].is-pinned`);
      await pinned.waitFor();
      if (width === 390) assert(await rowMenu.evaluate(el => el === document.activeElement));
      else assert(await pinned.evaluate(el => el === document.activeElement));
      const pins = await rsiApi(page, protocols.navigation, 'navigation', 'query', 6, 'read', {
        filter:{query:'', archived:false, workspace:{kind:'all'}}, after:null,
      });
      assert.equal(pins.status, 200);
      assert(!pins.body.entries.some(row => row.session === session));
      assert(pins.body.pins.some(row => row.entry?.session === session && row.entry.metadata.title === title));
      await checkRowTargets(pinned, width === 390);
      await page.screenshot({path:join(directory, 'pinned.png')});
      await showFlatSessions(page, session);
      assert.equal(await pinned.count(), 1);
      assert((await pinned.getAttribute('aria-label')).includes(title));
      await checkRowTargets(pinned, width === 390);
      await page.screenshot({path:join(directory, 'flat-pinned.png')});
      if (width === 390) await pinned.tap();
      else await pinned.press('Enter');
      await pinned.waitFor({state:'detached'});
      assert(await query(false));
      const archive = page.locator(`[data-archive-session="${session}"]`);
      await archive.waitFor({state:'attached'});
      if (width === 390) await page.keyboard.press('Escape');
      await input.fill('hold this turn');
      await page.locator('[data-action="send-prompt"]').click();
      await page.getByText('Waiting for cancellation.', {exact:true}).first().waitFor();
      await input.focus();
      await page.keyboard.press(archiveChord);
      const dialog = page.locator('dialog.rsi-archive-confirm[open]');
      await dialog.waitFor();
      const cancel = dialog.getByRole('button', {name:locale === 'en' ? 'Cancel' : '取消', exact:true});
      assert(await cancel.evaluate(el => el === document.activeElement));
      await page.screenshot({path:join(directory, 'confirm.png')});
      await cancel.click();
      assert(await query(false));
      await input.focus();
      await page.keyboard.press(archiveChord);
      await dialog.getByRole('button', {name:locale === 'en' ? 'Stop and archive' : '停止并归档', exact:true}).click();
      await dialog.waitFor({state:'detached'});
      await archive.waitFor({state:'detached'});
      assert(await query(true));
      await input.focus();
      if (width === 390) await navigation.click();
      await page.locator('[data-action="session-view-options"]').click();
      await page.locator('[data-action="filter-show-archived"]').click();
      const directoryRow = page.locator(`.rsi-session-scroll [data-session-id="${session}"]`);
      await directoryRow.filter({hasText:title}).waitFor();
      await page.locator('[data-action="search-history"]').click();
      const search = page.locator('search.rsi-history-search');
      const scope = search.getByRole('combobox');
      const searchbox = search.getByRole('searchbox');
      const result = search.locator(`[data-session-id="${session}"]`);
      assert.equal(await scope.inputValue(), 'show');
      await scope.selectOption('only');
      await result.filter({hasText:title}).waitFor();
      await searchbox.fill('hold this turn');
      await searchbox.press('Enter');
      const archived = search.locator('[data-history="messages"] > div').filter({has:page.locator(`[data-session-id="${session}"]`)});
      await archived.locator('p').filter({hasText:'hold this turn'}).first().waitFor();
      assert.equal(await result.textContent(), title);
      await page.screenshot({path:join(directory, 'archived.png')});
      await archived.getByRole('button', {name:locale === 'en' ? /Unarchive session/ : /取消归档/}).click();
      await result.waitFor({state:'detached'});
      assert(await query(false));
      assert(await searchbox.evaluate(el => el === document.activeElement));
      await scope.selectOption('default');
      await result.filter({hasText:title}).waitFor();
      await page.keyboard.press('Escape');
      await search.waitFor({state:'detached'});
      await archive.waitFor({state:'attached'});
      if (width === 390) {
        await archive.locator('..').locator('[data-factory="contextMenu.button"]').tap();
        await menu.locator('[data-menu-action="archive"]').tap();
      } else {
        await page.locator(`[data-session-id="${session}"]`).hover();
        await archive.click();
      }
      const undo = page.locator('[data-action="undo-archive"]');
      await undo.waitFor();
      assert(await query(true));
      assert(await undo.evaluate(el => {
        const text = document.createRange();
        text.selectNodeContents(el);
        return text.getClientRects().length === 1;
      }), 'the undo label fits on one line');
      if (width === 390) {
        const targets = await page.locator('.rsi-archive-notice button').evaluateAll(buttons =>
          buttons.map(button => [button.offsetWidth,button.offsetHeight]));
        console.info("Archive touch targets",JSON.stringify(targets));
        assert(targets.length === 2 && targets.every(([w,h]) => w >= 44 && h >= 44),
          'Archive touch targets ' + JSON.stringify(targets));
      }
      await page.screenshot({path:join(directory, 'undo.png')});
      await undo.click();
      await undo.waitFor({state:'detached'});
      assert(await query(false));
      results.push({locale, width, height, session, menuRename:true, pinnedInGroup:true,unpinnedInFlatList:true, cancelledWhileActive:true, stoppedAndArchived:true, restored:true, idleArchiveUndone:true});
    } finally {
      await context.close();
      await service.close();
    }
  }
  const remote = join(report, 'paired-device');
  await mkdir(remote, {recursive:true});
  const service = await startService({defaultWorkspace:true, binary:paired.binary, assets:paired.assets, report:remote});
  const context = await browser.newContext({locale:'en', ignoreHTTPSErrors:true});
  try {
    const page = await context.newPage();
    await connectWithDeviceReceipt(page, service.origin, service.register('archive peer'));
    await fixtureDefaultWorkspace(page, service.home);
    const input = page.locator('[data-composer-input]');
    await configureArchive(page);
    await input.fill('Paired device conversation');
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('[data-action="fork-turn"]').first().waitFor();
    const row = page.locator('.rsi-session-item.is-active');
    const id = await row.getAttribute('data-session-id');
    const response = await rsiApi(page, protocols.navigation, 'navigation', 'query', 6, 'read', {
      filter:{query:'', archived:false, workspace:{kind:'all'}}, after:null,
    });
    assert.equal(response.status, 200);
    assert.equal(response.body.can_archive, false);
    assert(response.body.entries.some(entry => entry.session === id));
    await showFlatSessions(page, id);
    await row.click({button:"right"});
    const menu = page.locator(".rsi-context-menu:visible");
    await menu.waitFor({timeout:5000});
    assert.equal(await menu.locator('[data-menu-action="archive"]').count(), 0);
    await menu.locator('[data-menu-action="pin"]').waitFor({timeout:4000});
    await page.keyboard.press("Escape");
    await row.hover();
    await page.locator(`[data-pin-session="${id}"]`).click();
    await page.locator(`[data-pin-session="${id}"].is-pinned`).waitFor();
    assert.equal(await page.locator('[data-archive-session]').count(), 0);
    await input.focus();
    await page.keyboard.press(archiveChord);
    await page.getByRole('alert').filter({hasText:'host workbench'}).waitFor();
    assert.equal(await row.getAttribute('data-session-id'), id);
    results.push({pairedDevice:id, flatPinApplied:true, canArchive:false, menuArchive:false, sidebarAction:false, shortcutUnavailable:true});
  } finally {
    await context.close();
    await service.close();
  }
  await writeBrowserResult(join(report, 'result.json'), browser, {results});
} finally {
  try { await browser.close(); } finally { await closePaired(); }
}
