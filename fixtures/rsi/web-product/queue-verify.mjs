import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithLocalLaunch, launchWorkbenchBrowser, writeBrowserResult, fixtureDefaultWorkspace, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
await mkdir(report, {recursive:true});
let browser, service, page;
const errors = [];
async function focusedRow(tab) {
  try {
    await tab.locator(row + ':focus').waitFor({timeout:3000});
  } catch (error) {
    const state = await tab.evaluate(() => ({
      focus:document.hasFocus(), element:document.activeElement?.tagName,
      kind:document.activeElement?.className, action:document.activeElement?.getAttribute('data-action'),
      open:!!document.querySelector('dialog[open]'), rows:document.querySelectorAll('[data-queue-slot]').length,
    }));
    throw new Error('Expected queue focus, got ' + JSON.stringify(state), {cause:error});
  }
}
const held = 'Please hold this turn';
const first = 'This message is queued';
const changed = '中文队列 ✓';
const wake = 'Follow up after the queued turn';
const withdrawn = 'Withdraw this pending input';
const row = '[data-queue-slot]:not([aria-disabled])';
const editor = '.rsi-queue-editor textarea';
const save = '[data-action="queue.save"]';
const prompt = '[data-composer-input]';
const stop = '[data-action=stop-turn]';

async function send(tab, message) {
  await tab.locator(prompt).fill(message);
  await tab.locator('[data-action=send-prompt]').click();
}
async function readText(tab, expected) {
  await tab.waitForFunction(({editor,expected}) => document.querySelector(editor)?.value === expected, {editor,expected});
}

try {
  service = await startService({defaultWorkspace:true, binary:paired.binary, assets:paired.assets, report, localWeb:true, foregroundHost:true});
  browser = await launchWorkbenchBrowser();
  const context = await browser.newContext({locale:'en-US',hasTouch:true,viewport:{width:1440,height:900},reducedMotion:'reduce'});
  context.setDefaultTimeout(15_000);
  context.on('page', tab => tab.on('pageerror', error => errors.push(error.name)));
  page = await context.newPage();
  await connectWithLocalLaunch(page,service.launchUrl);
  await fixtureDefaultWorkspace(page, service.home);
  await page.locator('[data-action=new-session]').click();
  await page.locator('[data-action=permission-options]').waitFor();
  await send(page,held);
  await page.getByText('Waiting for cancellation.').first().waitFor();
  const current = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
  const selected = '.rsi-session-item[data-session-id="' + current + '"]';
  const peer = await context.newPage();
  await peer.goto(service.origin);
  await waitForWorkbench(peer);
  await peer.locator(selected).click();
  await peer.locator(stop).waitFor();
  await send(page,first);
  await peer.locator(row).filter({hasText:first}).waitFor().catch(async error => {
    await peer.screenshot({path:join(report,'peer.png')});
    throw new Error(JSON.stringify({errors,peer:await peer.locator('.rsi-input-queue').allTextContents(),
      owner:await page.locator('.rsi-input-queue').allTextContents(),provider:service.provider.requests.map(r=>r.prompt)}),{cause:error});
  });
  await peer.locator(prompt).fill('Peer note');
  await peer.locator(row).click();
  await readText(peer,first);
  await peer.locator(editor).fill('Stale peer edit');
  const slot = await page.locator(row).getAttribute('data-queue-slot');
  const original = await page.locator(row).elementHandle();
  await page.locator(row).press('Enter');
  await readText(page,first);
  await page.keyboard.press('Escape');
  await page.locator(row + ':focus').waitFor();
  await page.keyboard.press('Enter');
  await readText(page,first);
  await page.locator(editor).fill(changed);
  await page.locator(save).click();
  await page.locator('.rsi-queue-editor').waitFor({state:'hidden'});
  await page.locator(row).filter({hasText:changed}).waitFor();
  await focusedRow(page);
  assert.equal(await original.evaluate(el => el === document.activeElement),true);
  await original.dispose();
  await peer.locator(editor).waitFor({state:'detached'});
  assert.equal(await peer.locator(prompt).evaluate(field => field.value), 'Peer note\n\nStale peer edit');
  await focusedRow(peer);
  assert.equal(await peer.locator(row).getAttribute('data-queue-slot'),slot);
  assert.equal(await peer.locator(row).innerText(),changed);
  await send(page,withdrawn);
  for (const tab of [page,peer]) {
    const disclosure = tab.locator('[data-action="queue.toggle"]');
    await disclosure.waitFor();
    if (await disclosure.getAttribute('aria-expanded') === 'false') await disclosure.click();
    await tab.locator(row).filter({hasText:withdrawn}).click();
    await readText(tab,withdrawn);
  }
  await peer.locator(editor).fill('Peer revision');
  await page.locator(editor).fill('My unsent revision');
  await page.locator(editor).dispatchEvent('keydown', {key:'Enter', isComposing:true});
  await page.locator('[data-action="queue.withdraw"]:enabled').click();
  for (const tab of [page,peer]) await tab.locator(editor).waitFor({state:'detached'});
  assert.equal(await peer.locator(prompt).evaluate(field => field.value), 'Peer note\n\nStale peer edit\n\nPeer revision');
  assert.equal(await page.locator(prompt).evaluate(field => field.value), 'My unsent revision');
  await peer.close();
  await page.locator(prompt).fill(wake);
  const views=[];
  for (const width of [1440,390,320]) {
    await page.setViewportSize({width,height:844});
    if (width < 768) await page.locator('[data-action=toggle-navigation][aria-expanded=false]:visible').first().waitFor();
    const geometry = await page.evaluate(() => {
      const rect = selector => document.querySelector(selector).getBoundingClientRect();
      const composer = rect('.rsi-composer'), queue = rect('.rsi-input-queue');
      const controls = ['[data-queue-slot]', ...['composer-actions','permission-options','model-options','stop-turn','alternate-send','send-prompt'].map(id => '[data-action='+id+']')];
      return {width:innerWidth,offset:queue.x-composer.x,overlap:queue.bottom-composer.top,
        left:composer.left,right:composer.right,
        targets:controls.map(selector => {
          const el = document.querySelector(selector);
          const {x,y,width,height} = el.getBoundingClientRect();
          const center = document.elementFromPoint(x+width/2,y+height/2);
          const hit = el.contains(center);
          return {selector,x,y,width,height,clipped:el.scrollWidth > el.clientWidth,hit,
            ...(!hit && {cover:center?.tagName, class:center?.getAttribute('class'), action:center?.getAttribute('data-action')})};
        })};
    });
    const model = page.locator('[data-action=model-options]');
    assert.ok((await model.getAttribute('aria-label')).includes('fixture-model'));
    const icon = await model.locator('[data-icon=models]').isVisible();
    const label = model.locator('.rsi-model-label > :first-child');
    assert.equal(await label.textContent(), 'fixture-model');
    assert.notEqual(icon, await label.isVisible());
    const effort = model.locator('.rsi-model-effort');
    if (await effort.isVisible()) {
      assert.ok(await effort.evaluate(el => {
        const line = el.parentElement.getBoundingClientRect();
        const detail = el.getBoundingClientRect();
        return detail.top >= line.bottom - 1 ||
          (detail.bottom <= line.bottom + 1 && el.scrollWidth <= el.clientWidth);
      }), 'show the full effort or yield space to the model');
    }
    views.push({...geometry, modelIcon:icon});
    await page.screenshot({path:join(report,'queue-'+width+'.png')});
    assert.ok(Math.abs(geometry.offset) <= 1 && geometry.overlap <= 1,JSON.stringify(geometry));
    const [,,permissionTarget,modelTarget] = geometry.targets;
    assert.ok(modelTarget.x - permissionTarget.x - permissionTarget.width >= 6, JSON.stringify(geometry));
    const centers = geometry.targets.slice(1).map(t => t.y+t.height/2);
    assert.ok(Math.max(...centers) - Math.min(...centers) <= 1, JSON.stringify(geometry));
    for (const [i,t] of geometry.targets.entries()) {
      assert.ok(t.hit && !t.clipped && t.x >= geometry.left && t.x + t.width <= geometry.right + 1 &&
        t.width >= 44 && t.height >= 44, JSON.stringify(t));
      for (const other of geometry.targets.slice(0,i)) {
        assert.ok(t.x >= other.x+other.width || t.y >= other.y+other.height, JSON.stringify([t,other]));
      }
    }
  }
  await page.locator(stop).click();
  await page.locator('.rsi-input-queue strong').filter({hasText:'paused'}).waitFor();
  assert.deepEqual(await page.locator('.rsi-entry-user .rsi-entry-body').allTextContents(),[held]);
  assert.equal(await page.locator(prompt).evaluate(field => field.value),wake);
  assert.equal(service.provider.requests.length,1);
  const outcomes = () => page.locator('.rsi-turn-outcome, [data-action="toggle-turn-fold"]');
  await outcomes().filter({hasText:'Stopped'}).waitFor({timeout:5000});
  const [oldHost] = service.foregroundPids;
  await page.close();
  await service.restart();
  const [newHost] = service.foregroundPids;
  assert(oldHost && newHost && oldHost !== newHost);
  page = await context.newPage();
  await connectWithLocalLaunch(page, service.launchUrl);
  await waitForWorkbench(page);
  await page.locator(selected).click();
  await page.locator('.rsi-input-queue strong').filter({hasText:'paused'}).waitFor();
  assert.equal(await page.locator(row).getAttribute('data-queue-slot'),slot);
  await page.setViewportSize({width:320,height:844});
  await page.locator(row).click();
  await readText(page,changed);
  await page.screenshot({path:join(report,'queue-editor.png')});
  await page.keyboard.press('Escape');
  await page.locator('[data-action="queue.resume"]').click();
  await page.getByText('Reviewed: '+changed,{exact:false}).first().waitFor();
  await page.locator(stop).waitFor({state:'hidden'});
  assert.deepEqual(service.provider.requests.map(r => r.prompt),[held,changed]);
  await send(page,wake);
  await page.getByText('Reviewed: '+wake,{exact:false}).first().waitFor();
  await page.locator(stop).waitFor({state:'hidden'});
  await page.locator('.rsi-input-queue').waitFor({state:'detached'});
  const status = await outcomes().allTextContents();
  assert.equal(status[0], 'Stopped');
  assert.equal(status.length, 3);
  for (const text of status.slice(1)) assert.match(text, /^Completed in \d+s$/);
  const delivery = service.provider.requests.map(r => r.prompt);
  assert.deepEqual(delivery,[held,changed,wake]);
  assert.deepEqual(await page.locator('.rsi-entry-user .rsi-entry-body').allTextContents(),delivery);
  assert.deepEqual(errors,[]);
  await writeBrowserResult(join(report,'result.json'), browser, {
    platform:process.platform,views,peerReplacement:true,withdrawalRescue:true,restoredFocus:true,sameControlAfterEdit:true,
    paused:true,restartedHost:true,resumed:true,status,delivery,
  });
} catch (error) {
  if (page) await page.screenshot({path:join(report,'failed.png')}).catch(() => {});
  throw error;
} finally {
  await browser?.close();
  await service?.close();
  await closePaired();
}
