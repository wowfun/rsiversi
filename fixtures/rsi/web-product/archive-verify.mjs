import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {paired, closePaired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithDeviceReceipt, connectWithLocalLaunch, launchBrowserOptions, protocols, fixtureDefaultWorkspace, rsiApi} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
const results = [];
const archiveChord = process.platform === 'linux' ? 'Control+Shift+Comma' : 'Control+Alt+a';
async function configureArchive(page) {
  if (process.platform !== 'linux') return;
  await page.locator('textarea[name="prompt"]').focus();
  await page.keyboard.press('Control+/');
  const binding = page.locator('dialog.rsi-shortcuts[open] [data-shortcut="archive-session"]');
  await binding.click();
  await page.keyboard.press(archiveChord);
  await binding.locator('kbd').filter({hasText:','}).waitFor();
  await page.keyboard.press('Escape');
  await binding.waitFor({state:'hidden'});
}
const browser = await chromium.launch(launchBrowserOptions());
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
      const input = page.locator('textarea[name="prompt"]');
      const title = 'Archive fixture ' + locale;
      await configureArchive(page);
      await input.fill(title);
      await page.locator('[data-action="send-prompt"]').click();
      await page.locator('#rsi-conversation-heading button').filter({hasText:title}).waitFor();
      await page.locator('[data-action="fork-turn"]').first().waitFor();
      const navigation = page.locator('[data-action="toggle-navigation"]:visible');
      if (width === 390) await navigation.click();
      const session = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
      const query = async archived => {
        const response = await rsiApi(page, protocols.navigation, 'navigation', 'query', 5, 'read', {
          filter:{query:'', archived, workspace:{kind:'all'}}, after:null,
        });
        assert.equal(response.status, 200);
        assert.equal(response.body.can_archive, true);
        return response.body.entries.some(row => row.session === session);
      };
      assert(await query(false));
      const pin = page.locator(`[data-pin-session="${session}"]`);
      await pin.focus();
      await pin.press('Enter');
      const pinned = page.locator(`[data-pin-session="${session}"].is-pinned`);
      await pinned.waitFor();
      assert(await pinned.evaluate(el => el === document.activeElement));
      const pins = await rsiApi(page, protocols.navigation, 'navigation', 'pinned', 5, 'read', {
        query:'', archived:false, workspace:{kind:'all'},
      });
      assert.equal(pins.status, 200);
      assert(pins.body.entries.some(row => row.entry?.session === session && row.entry.metadata.title === title));
      await page.screenshot({path:join(directory, 'pinned.png')});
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
      await page.locator('[data-action="search-history"]').click();
      const search = page.locator('search.rsi-history-search');
      await search.getByRole('checkbox').check();
      const result = search.locator('.rsi-archive-result').filter({hasText:title});
      await result.waitFor();
      await page.screenshot({path:join(directory, 'archived.png')});
      await result.getByRole('button', {name:locale === 'en' ? /Restore session/ : /恢复会话/}).click();
      await result.waitFor({state:'detached'});
      assert(await query(false));
      assert(await search.getByRole('searchbox').evaluate(el => el === document.activeElement));
      await page.keyboard.press('Escape');
      await search.waitFor({state:'detached'});
      await archive.waitFor({state:'attached'});
      if (width === 390) await archive.tap();
      else {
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
      await page.screenshot({path:join(directory, 'undo.png')});
      await undo.click();
      await undo.waitFor({state:'detached'});
      assert(await query(false));
      results.push({locale, width, height, session, pinnedAndUnpinned:true, cancelledWhileActive:true, stoppedAndArchived:true, restored:true, idleArchiveUndone:true});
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
    const input = page.locator('textarea[name="prompt"]');
    await configureArchive(page);
    await input.fill('Paired device conversation');
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('[data-action="fork-turn"]').first().waitFor();
    const row = page.locator('.rsi-session-item.is-active');
    const id = await row.getAttribute('data-session-id');
    const response = await rsiApi(page, protocols.navigation, 'navigation', 'query', 5, 'read', {
      filter:{query:'', archived:false, workspace:{kind:'all'}}, after:null,
    });
    assert.equal(response.status, 200);
    assert.equal(response.body.can_archive, false);
    assert(response.body.entries.some(entry => entry.session === id));
    await row.hover();
    await page.locator(`[data-pin-session="${id}"]`).click();
    await page.locator(`[data-pin-session="${id}"].is-pinned`).waitFor();
    assert.equal(await page.locator('[data-archive-session]').count(), 0);
    await input.focus();
    await page.keyboard.press(archiveChord);
    await page.getByRole('alert').filter({hasText:'host workbench'}).waitFor();
    assert.equal(await row.getAttribute('data-session-id'), id);
    results.push({pairedDevice:id, pinApplied:true, canArchive:false, sidebarAction:false, shortcutUnavailable:true});
  } finally {
    await context.close();
    await service.close();
  }
  await writeFile(join(report, 'result.json'), JSON.stringify(results, null, 2));
} finally {
  try { await browser.close(); } finally { await closePaired(); }
}
