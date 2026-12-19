import assert from 'node:assert/strict';
import {mkdir, readdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {observeJsonStream} from './model-stream-probe.mjs';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {connectWithDeviceReceipt, launchWorkbenchBrowser, writeBrowserResult, protocols, registerWorkspace, rsiApi, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a new report directory');
await mkdir(report, {recursive:true});
let service, browser, page;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report});
  browser = await launchWorkbenchBrowser();
  page = await browser.newPage({ignoreHTTPSErrors:true,locale:'en',viewport:{width:1440,height:900}});
  await connectWithDeviceReceipt(page, service.origin, service.register('sidebar navigation'));
  const browseRoot = join(service.workspace, 'picker');
  await mkdir(join(browseRoot, 'Alpha'), {recursive:true});
  await mkdir(join(browseRoot, '.tools'));
  await mkdir(join(browseRoot, '子目录', 'Leaf'), {recursive:true});
  const longName = '界'.repeat(process.platform === 'win32' ? 100 : 85);
  await mkdir(join(browseRoot, longName));
  const opener = page.locator('[data-action="add-workspace"]');
  await opener.click();
  const picker = page.getByRole('dialog');
  const pathField = picker.locator('[name="directory"]');
  const browse = picker.getByRole('button', {name:'Browse directories'});
  const missing = join(browseRoot, 'missing');
  await pathField.fill(missing);
  await browse.click();
  await picker.getByRole('status').getByText(/Directory browsing is unavailable/).waitFor();
  assert.equal(await pathField.inputValue(), missing);
  await pathField.fill(browseRoot);
  await browse.click();
  const child = picker.getByRole('button', {name:'子目录',exact:true});
  await child.waitFor();
  const names = picker.locator('.rsi-directory-list button:visible');
  assert.deepEqual(await names.allTextContents(), ['Alpha','子目录',longName]);
  const show = picker.getByRole('checkbox',{name:'Show hidden'});
  await show.check();
  const folderFilter = picker.getByRole('searchbox');
  await folderFilter.fill('.TO');
  assert.deepEqual(await names.allTextContents(),['.tools']);
  await show.uncheck();
  assert.equal(await names.count(),0);
  await folderFilter.fill('');
  const physicalRoot = await pathField.inputValue();
  await child.click();
  await picker.getByRole('button', {name:'Leaf',exact:true}).waitFor();
  assert.equal(await pathField.inputValue(), physicalRoot + '/子目录');
  assert.equal(await picker.locator('.rsi-directory-list:visible').count(),2);
  assert.equal(await child.getAttribute('aria-current'),'true');
  for (const control of [browse, picker.getByRole('button',{name:'Back',exact:true}), show]) {
    assert(await control.evaluate(el => {
      const box = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(box.x + box.width/2,box.y + box.height/2));
    }), 'navigation control unobscured');
  }
  await picker.screenshot({path:join(report,'columns.png')});
  await picker.getByRole('button', {name:'Back',exact:true}).click();
  await child.waitFor();
  assert.equal(await pathField.inputValue(), physicalRoot);
  assert(await pathField.evaluate(el => el === document.activeElement));
  assert.equal(await picker.locator('[role=status]').textContent(), '');
  await picker.getByRole('button',{name:'New folder'}).click();
  const create = page.getByRole('dialog',{name:'New folder',exact:true});
  const name = create.getByRole('textbox',{name:'Folder name'});
  await name.fill('bad/path');
  await name.press('Enter');
  await create.getByRole('alert').waitFor();
  assert(!(await readdir(browseRoot)).includes('bad'));
  await name.fill('Alpha');
  await name.press('Enter');
  await page.waitForFunction(() => {
    const alert = document.querySelector('.rsi-create-directory [role=alert]')?.textContent;
    return alert && !alert.includes('one folder name');
  });
  await create.screenshot({path:join(report,'create.png')});
  await name.fill('New directory');
  assert.equal(await create.locator('[role=alert]').textContent(),'');
  assert(await create.getByRole('alert').isHidden());
  await name.press('Enter');
  await create.waitFor({state:'detached'});
  await picker.getByRole('button',{name:'New directory',exact:true}).waitFor();
  assert.equal(await pathField.inputValue(),physicalRoot+'/New directory');
  assert.deepEqual(await readdir(join(browseRoot,'New directory')),[]);
  await picker.locator('.rsi-directory-trail').getByRole('button',{name:'picker',exact:true}).click();
  await page.waitForFunction(expected => document.querySelector('[name="directory"]').value === expected,physicalRoot);
  assert.equal(await picker.locator('.rsi-directory-list').count(),1);
  await page.screenshot({path:join(report,'browse.png')});
  await page.setViewportSize({width:390,height:844});
  const wide = picker.getByRole('button', {name:longName,exact:true});
  await wide.scrollIntoViewIfNeeded();
  assert(await wide.evaluate(button => {
    const list = button.parentElement;
    return list.scrollWidth <= list.clientWidth && button.scrollHeight <= button.clientHeight;
  }));
  assert(await picker.locator('[aria-current=location]').evaluate(el => {
    const box = el.getBoundingClientRect();
    return box.left >= 0 && box.right <= innerWidth;
  }), 'the last breadcrumb stays visible after narrowing');
  await picker.screenshot({path:join(report,'browse-narrow.png')});
  await wide.press('Enter');
  await page.waitForFunction(expected => document.querySelector('[name="directory"]')?.value === expected,
    physicalRoot + '/' + longName);
  await page.setViewportSize({width:1440,height:900});
  await page.keyboard.press('Escape');
  await picker.waitFor({state:'hidden'});
  assert(await opener.evaluate(el => el === document.activeElement));
  const count = 65;
  let oldestWorkspace;
  for (let index = 0; index < count; index++) {
    const directory = join(service.workspace, 'workspace-' + index);
    await mkdir(directory);
    const workspace = await registerWorkspace(page, directory);
    if (!index) oldestWorkspace = workspace.id;
    const id = 'conversation-' + String(index).padStart(2, '0');
    const reply = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation',
      {workspace_id:workspace.id, fresh:id, agent_preset_id:null});
    assert.equal(reply.status, 200, reply.rawText);
    assert.equal(reply.body.session_id, id);
  }
  async function measure(read, size) {
    let after = null, rows = 0, pages = 0, bytes = 0;
    do {
      const result = await read(after);
      assert.equal(result.status, 200, result.rawText);
      rows += size(result.body);
      bytes += Buffer.byteLength(result.rawText);
      pages++;
      after = result.body.next;
    } while (after);
    return {rows,pages,bytes};
  }
  const filter = {query:'',archived:false,workspace:{kind:'all'}};
  const recent = await measure(after => rsiApi(page, protocols.session, 'session','recent',11,'read',{after,limit:50}), p => p.sessions.length);
  const navigation = await measure(after => rsiApi(page, protocols.navigation, 'navigation','query',5,'read',{filter,after}), p => p.entries.length);
  const pins = await rsiApi(page, protocols.navigation, 'navigation','pinned',5,'read',filter);
  assert.equal(pins.status, 200, pins.rawText);
  const pinBytes = Buffer.byteLength(pins.rawText);
  assert.equal(navigation.rows, count);
  const discovery = {subscriptions:0, reads:0, snapshots:0};
  page.on('request', request => {
    if (request.url().endsWith('/workspace-plugins/list/1/read') && request.postDataJSON()?.workspace_id === oldestWorkspace) discovery.reads++;
  });
  page.on('websocket', socket => {
    const observer = observeJsonStream((path, body) => {
      if (!path.includes('/workspace-plugins/') || JSON.parse(body).workspace_id !== oldestWorkspace) return false;
      if (path.endsWith('/list/1/read')) discovery.reads++;
      if (!path.endsWith('/observe/1/stream')) return false;
      discovery.subscriptions++;
      return true;
    }, () => discovery.snapshots++);
    socket.on('framesent', observer.sent);
    socket.on('framereceived', observer.received);
  });
  await page.reload();
  await waitForWorkbench(page);
  const rows = page.locator('.rsi-session-item');
  const more = page.getByRole('button', {name:'Load older sessions'});
  await more.waitFor();
  assert.equal(await page.locator('[data-action="select-workspace"]').filter({hasText:/^workspace-\d+$/}).count(), count);
  const initiallyMounted = await rows.count();
  assert(initiallyMounted <= 1);
  for (const index of [1,2]) {
    const workspace = page.getByRole('group', {name:'workspace-' + index,exact:true});
    const toggle = workspace.locator('[data-action="toggle-workspace"]');
    if (await toggle.getAttribute('aria-expanded') === 'false') await toggle.press('Enter');
    const blank = workspace.getByRole('button', {name:'Shared draft', exact:true});
    assert.equal(await blank.getAttribute('aria-description'), 'conversation-0' + index);
  }
  await more.focus();
  await more.press('Enter');
  const oldest = page.locator('button[data-session-id="conversation-00"]');
  await oldest.waitFor();
  assert.equal(await oldest.textContent(), 'Shared draft');
  assert.equal(await oldest.getAttribute('title'), 'conversation-00');
  assert.equal(new Set(await rows.evaluateAll(items => items.map(row => row.dataset.sessionId))).size, await rows.count());
  assert.equal(await oldest.evaluate(el => el === document.activeElement), true);
  assert(await rows.count() < count);
  assert.equal(await more.count(), 0);
  const focusRing = await oldest.evaluate(el => {
    const row = el.getBoundingClientRect();
    const viewport = el.closest('.rsi-session-scroll').getBoundingClientRect();
    const style = getComputedStyle(el);
    const width = parseFloat(style.outlineWidth);
    const outset = width + parseFloat(style.outlineOffset);
    return {visible:el.matches(':focus-visible') && style.outlineStyle !== 'none' && width > 0,
      clearance:[row.left - viewport.left, viewport.right - row.right,
        row.top - viewport.top, viewport.bottom - row.bottom].map(distance => distance - outset)};
  });
  await page.screenshot({path:join(report,'older-page.png')});
  assert.equal(focusRing.visible, true);
  assert.ok(Math.min(...focusRing.clearance) >= 0, JSON.stringify(focusRing));
  await oldest.press('Enter');
  await page.locator('[data-session-id="conversation-00"][aria-current="page"]').waitFor();
  await page.locator('[data-action="conversation-actions"]').waitFor();
  await waitUntil(() => discovery.snapshots > 0, 'initial workspace plugin inventory', 5000);
  assert.equal(service.provider.requests.length, 0);
  await writeBrowserResult(join(report,'result.json'), browser, {platform:process.platform,
    picker:{columns:2, hiddenFilter:true, physicalCreation:true}, first_page:64,total:count,focused:'conversation-00',attached:'conversation-00',provider_requests:0,
    recent, navigation, pin_bytes:pinBytes, focus_ring:focusRing, initially_mounted:initiallyMounted, discovery});
  assert.deepEqual(discovery, {subscriptions:1, reads:0, snapshots:1});
} catch (error) {
  if (page) {
    await page.screenshot({path:join(report,'failure.png'),timeout:5000}).catch(() => {});
    await writeFile(join(report,'failure.txt'), await page.locator('body').innerText().catch(() => String(error)));
  }
  throw error;
} finally {
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
