import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {paired, closePaired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {connectWithDeviceReceipt, connectWithLocalLaunch, launchWorkbenchBrowser, writeBrowserResult, protocols, fixtureDefaultWorkspace, rsiApi, chooseConversationAction, isSessionSettled} from './workbench-browser.mjs';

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
  await page.locator('[data-action="footer-menu"]').click();
  await page.locator('[data-action="open-shortcuts"]').click();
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

async function checkScheduleArchive(page, session, directory, locale) {
  const action = name => page.locator(`[data-action="${name}"]`);
  async function revealSidebar() {
    const toggle = page.locator('[data-action="toggle-navigation"][aria-expanded="false"]:visible');
    if (await toggle.count()) await toggle.first().click();
  }
  const row = page.locator(`.rsi-session-scroll [data-session-id="${session}"]`);
  await revealSidebar();
  await row.click();
  await revealSidebar();
  await action('open-schedules').click();
  await action('reminder-options').click();
  await action('manual-reminder').click();
  const editor = page.locator('.rsi-schedule-editor');
  const sample = 'ghp_' + 'x'.repeat(36);
  const label = 'Upcoming-' + 'w'.repeat(60);
  const title = label + ' ' + sample;
  const instruction = 'Check the pending review.';
  await editor.locator('[name=title]').fill(title);
  await editor.locator('[name=task]').fill(instruction);
  await editor.locator('[name=delivery]').selectOption('linked');
  await editor.locator('[name=destination]').selectOption(session);
  await editor.locator('[name=frequency]').selectOption('interval');
  await editor.locator('[name=minutes]').fill('1440');
  await action('save-reminder').click();
  const saved = action('select-reminder').filter({hasText:label});
  await saved.waitFor();
  const id = await saved.evaluate(button => button.closest('li').dataset.taskId);
  assert(id);
  await action('close-schedules').click();
  await revealSidebar();
  const clock = row.locator('.rsi-session-clock');
  await clock.waitFor({state:'attached'});
  const masked = await clock.getAttribute('aria-label');
  assert(masked.startsWith(label) && !masked.includes(sample));
  const touch = await page.evaluate(() => matchMedia('(pointer: coarse)').matches);
  if (!touch) {
    await row.hover();
    const card = page.locator('#rsi-session-preview');
    await card.locator('.rsi-session-schedule').waitFor();
    assert((await card.innerText()).includes(masked));
    assert(!(await card.innerHTML()).includes(sample));
    await page.screenshot({path:join(directory, 'scheduled-preview.png')});
    assert(await card.evaluate(el => el.scrollWidth === el.clientWidth));
  }
  await action('session-view-options').click();
  await action('group-workspace').click();
  async function archiveAll() {
    await revealSidebar();
    const workspace = page.locator('.rsi-workspace-group').filter({has:page.locator(`[data-session-id="${session}"]`)});
    await workspace.locator('.rsi-workspace-row').hover();
    await workspace.locator('[data-action="workspace-actions"]').click();
    await page.locator('[data-menu-action="archive-all"]').click();
  }
  await archiveAll();
  const dialog = page.locator('dialog.rsi-archive-confirm[open]');
  const en = locale === 'en';
  async function checkPrompt(name) {
    await dialog.waitFor();
    assert.equal(await dialog.getByRole('heading').textContent(), en ? 'Archive and pause scheduled tasks?' : '归档并暂停定时任务？');
    assert((await dialog.innerText()).includes(en ? 'work running when you confirm will stop' : '仍在运行的工作将停止'));
    assert((await dialog.locator('li').innerText()).includes(masked));
    assert(!(await dialog.innerHTML()).includes(sample));
    await page.screenshot({path:join(directory, name + '.png')});
    assert(await dialog.evaluate(el => el.scrollWidth === el.clientWidth));
    if (touch) assert(await dialog.getByRole('button').evaluateAll(buttons =>
      buttons.every(el => el.offsetWidth >= 44 && el.offsetHeight >= 44)));
  }
  async function checkHeld(archived) {
    const {status,body} = await rsiApi(page, protocols.session, 'session', 'scheduled-tasks', 6, 'read', null);
    assert.equal(status, 200);
    const source = body.sessions.find(group => group.position.session_id === session);
    assert.equal(source.archived, archived);
    const rule = source.reminders.find(item => item.rule.id === id).rule;
    assert.equal(rule.title, title);
    assert.equal(rule.prompt, instruction);
    assert.equal(rule.active, true);
  }
  await checkPrompt('scheduled-workspace');
  await dialog.getByRole('button', {name:en ? 'Cancel' : '取消', exact:true}).click();
  await checkHeld(false);
  await row.press('Shift+F10');
  await page.locator('[data-menu-action="archive"]').click();
  await checkPrompt('scheduled-session');
  await dialog.getByRole('button', {name:en ? 'Archive session' : '归档会话', exact:true}).click();
  const undo = action('undo-archive');
  await undo.waitFor();
  await checkHeld(true);
  await undo.click();
  await undo.waitFor({state:'detached'});
  await checkHeld(false);
  await archiveAll();
  await dialog.getByRole('button', {name:en ? 'Archive workspace conversations' : '归档工作区全部会话', exact:true}).click();
  await dialog.waitFor({state:'detached'});
  await checkHeld(true);
  const notice = page.locator('.rsi-archive-notice');
  await notice.getByRole('status').filter({hasText:/\b1\b/}).waitFor();
  assert.equal(await undo.count(), 0);
  await notice.getByRole('button').click();
  await notice.waitFor({state:'detached'});

  await revealSidebar();
  await action('session-view-options').click();
  await action('filter-show-archived').click();
  await row.click();
  await page.locator('.rsi-entry-assistant').first().waitFor();
  await action('fork-turn').first().waitFor();
  const restore = action('unarchive-active');
  await restore.waitFor();
  const input = page.locator('[data-composer-input]');
  const draft = 'Keep this draft until restored';
  await input.fill(draft);
  const send = action('send-prompt');
  assert(await send.isDisabled());
  await input.press('Enter');
  assert.equal(await input.evaluate(field => field.value), draft);
  assert(await restore.evaluate(el => {
    const box = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(box.x + box.width/2, box.y + box.height/2));
  }));
  if (touch) assert(await restore.evaluate(el => el.offsetHeight >= 44 && el.offsetWidth >= 44));
  await page.screenshot({path:join(directory,'archived-conversation.png')});
  await restore.press('Enter');
  await restore.waitFor({state:'detached'});
  await checkHeld(false);
  assert.equal(await input.evaluate(field => field.value), draft);
  assert(await send.isEnabled());
}

async function checkPausedPeer(browser, service, owner, session, directory) {
  const context = await browser.newContext({locale:'en',ignoreHTTPSErrors:true});
  try {
    const peer = await context.newPage();
    await connectWithDeviceReceipt(peer, service.origin, service.register('paused archive reader'));
    const selector = `.rsi-session-scroll [data-session-id="${session}"]`;
    const row = peer.locator(selector);
    await owner.locator(selector).click();
    await row.click();
    const input = peer.locator('[data-composer-input]');
    const send = peer.locator('[data-action=send-prompt]');
    await input.fill('Please hold this turn');
    await send.click();
    const stop = peer.locator('[data-action=stop-turn]');
    await stop.waitFor();
    assert(await stop.isDisabled());
    assert.match(await stop.getAttribute('title'), /Host owner/);
    await stop.focus();
    assert(await stop.evaluate(button => button === document.activeElement));
    await peer.keyboard.press('Enter');
    await input.focus();
    await peer.keyboard.press('Escape');
    await peer.keyboard.press('Escape');
    await peer.getByText('Waiting for cancellation.', {exact:true}).last().waitFor();
    const queued = 'Resume after unarchiving';
    await input.fill(queued);
    await send.click();
    const item = peer.locator('[data-queue-slot]:not([aria-disabled])').filter({hasText:queued});
    await item.waitFor();
    const removed = 'Withdraw this waiting message';
    await input.fill(removed);
    await send.click();
    const disclosure = peer.locator('[data-action="queue.toggle"]');
    await disclosure.waitFor();
    if (await disclosure.getAttribute('aria-expanded') === 'false') await disclosure.click();
    const withdraw = peer.locator('[data-queue-slot]:not([aria-disabled])').filter({hasText:removed});
    await withdraw.waitFor();
    assert(await peer.locator('.rsi-error-banner').isHidden());
    await peer.screenshot({path:join(directory,'peer-stop.png')});
    await owner.locator('[data-action=stop-turn]').click();
    const resume = peer.locator('[data-action="queue.resume"]');
    await resume.waitFor();
    const draft = 'Draft on another device';
    await input.fill(draft);
    const requests = service.provider.requests.length;
    async function change(action) {
      const {status,body} = await rsiApi(owner,protocols.navigation,'navigation','archive',1,'mutation',{session,action});
      assert.equal(status,200);
      assert.equal(body.metadata.archived,action === 'archive');
    }
    await change('archive');
    const notice = peer.locator('.rsi-composer-archive');
    await notice.getByText(/Host owner/).waitFor();
    assert.equal(await notice.getByRole('button').count(),0);
    assert(await send.isDisabled());
    assert(await resume.isHidden());
    assert.equal(await row.count(),0);
    await withdraw.click();
    await peer.locator('[data-action="queue.withdraw"]:enabled').click();
    await withdraw.waitFor({state:'detached'});
    await item.waitFor();
    await peer.screenshot({path:join(directory,'archived-peer.png')});
    await change('restore');
    await resume.waitFor();
    assert.equal(await notice.count(),0);
    assert.equal(await input.evaluate(field => field.value), draft);
    assert(await send.isEnabled());
    assert.equal(service.provider.requests.length,requests);
    await resume.click();
    await peer.getByText('Reviewed: '+queued,{exact:false}).first().waitFor();
    await peer.locator('[data-action=stop-turn]').waitFor({state:'hidden'});
    assert.equal(service.provider.requests.length,requests+1);
    assert.equal(service.provider.requests.at(-1).prompt,queued);
  } finally {
    await context.close();
  }
}

async function checkDockedArchive(browser, service, owner, primary, directory) {
  await owner.locator('[data-action="new-session"]').click();
  const prompt = 'Independent conversation in the side pane';
  await owner.locator('[data-composer-input]').fill(prompt);
  await owner.locator('[data-action="send-prompt"]').click();
  await owner.getByText('Reviewed: ' + prompt,{exact:false}).first().waitFor();
  const id = await owner.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
  assert(id && id !== primary);
  await waitUntil(() => isSessionSettled(owner,id),'side conversation creation');
  const context = await browser.newContext({locale:'en',ignoreHTTPSErrors:true});
  try {
    async function openSide(page, role) {
      await page.setViewportSize({width:1680,height:900});
      const row = session => page.locator(`.rsi-session-scroll [data-session-id="${session}"]`);
      await row(primary).click();
      const main = page.locator('[data-composer-input]');
      const primaryDraft = role+' main draft';
      await main.fill(primaryDraft);
      const dock = page.locator('#rsi-inspector');
      if (!await dock.isVisible()) await page.locator('[data-action="open-inspector"]').click();
      await row(id).dragTo(dock,{targetPosition:{x:80,y:230}});
      const pane = page.locator(`[data-sidebar-chat="${id}"]`);
      const editor = pane.locator('.rsi-child-composer');
      const input = editor.locator('textarea');
      await input.waitFor();
      return {page, main, primaryDraft, input, draft:role+' side draft', send:editor.locator('.rsi-send'),
        notice:editor.locator('.rsi-composer-archive'), stop:pane.getByRole('button',{name:'Stop',exact:true})};
    }
    const peer = await context.newPage();
    await connectWithDeviceReceipt(peer,service.origin,service.register('side reader'));
    const local = await openSide(owner,'owner');
    const remote = await openSide(peer,'peer');
    await remote.input.fill('Please hold this turn');
    await remote.send.click();
    await remote.stop.waitFor();
    assert(await remote.stop.isDisabled());
    await owner.locator(`[data-sidebar-chat="${id}"]`).getByText('Waiting for cancellation.',{exact:true}).waitFor();
    await local.stop.click();
    await remote.stop.waitFor({state:'hidden'});
    for (const side of [local,remote]) await side.input.fill(side.draft);
    const result = await rsiApi(owner, protocols.navigation,'navigation','archive',1,'mutation',{session:id,action:'archive'});
    assert.equal(result.status,200);
    for (const side of [local,remote]) {
      await side.notice.waitFor();
      await side.input.press('Enter');
      assert(await side.send.isDisabled());
      assert.equal(await side.input.inputValue(),side.draft);
    }
    assert.equal(await remote.notice.getByRole('button').count(),0);
    await chooseConversationAction(peer,'[data-dock-tab="files"]');
    await remote.input.waitFor({state:'hidden'});
    await peer.locator(`[data-dock-strip-tab="chat:${id}"]`).click();
    await remote.notice.waitFor();
    assert(await remote.send.isDisabled());
    await owner.screenshot({path:join(directory,'archived-side.png')});
    await local.notice.getByRole('button',{name:'Unarchive session',exact:true}).click();
    for (const side of [local,remote]) {
      await side.notice.waitFor({state:'detached'});
      assert(await side.send.isEnabled());
      assert.equal(await side.input.inputValue(),side.draft);
      assert.equal(await side.main.evaluate(el => el.value),side.primaryDraft);
      assert.equal(await side.page.locator('.rsi-session-item.is-active').getAttribute('data-session-id'),primary);
    }
  } finally {
    await context.close();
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
      await input.fill(title);
      await page.locator('[data-action="send-prompt"]').click();
      await page.locator('#rsi-conversation-heading button').filter({hasText:title}).waitFor();
      await page.locator('[data-action="fork-turn"]').first().waitFor();
      const navigation = page.locator('[data-action="toggle-navigation"]:visible');
      if (width === 390) await navigation.click();
      await configureArchive(page);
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
      else {
        await row.click();
        await page.mouse.move(width / 2, height / 2);
        assert(await row.evaluate(button => button.hasAttribute('data-tail-time')
          && getComputedStyle(button,'::after').display !== 'none'));
        assert(await archive.isHidden());
        await page.screenshot({path:join(directory, 'flat-selected.png')});
        await row.press('Tab');
        assert(await rowMenu.evaluate(button => document.activeElement === button && button.offsetWidth > 0));
        assert(await archive.isVisible());
      }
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
      await result.filter({hasText:title}).waitFor();
      await scope.selectOption('default');
      assert.equal(await result.count(),0,"Hide archived removes the result from the empty search");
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
      if (width !== 390) await checkPausedPeer(browser, service, page, session, directory);
      await checkScheduleArchive(page, session, directory, locale);
      if (width !== 390) await checkDockedArchive(browser, service, page, session, directory);
      results.push({locale, width, height, session, menuRename:true, pinnedInGroup:true,unpinnedInFlatList:true, cancelledWhileActive:true, stoppedAndArchived:true, restored:true, idleArchiveUndone:true, scheduleHeldAndRestored:true, retainedArchivedDraft:true, pausedPeer:width !== 390, archivedSide:width !== 390});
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
