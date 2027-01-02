import assert from 'node:assert/strict';
import {access, mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import { openSidebarSettings,
  openWorkspaceSession, switchAutoReview,
  emulateTheme,
  colorContrast, connectWithLocalLaunch, isSessionSettled, launchWorkbenchBrowser, writeBrowserResult, protocols,
  fixtureDefaultWorkspace, rsiApi, waitForWorkbench,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
await mkdir(report, {recursive:true});
const errors = [];
const writes = [];
let browser, service, page;
const setting = '#rsi-setting-display-default_permission';
const accessButton = '[data-action=permission-options]';
const permission = mode => `[data-permission-preset="${mode}"]`;

async function selected(tab, mode) {
  await tab.locator(`${accessButton}[data-permission="${mode}"]:enabled`).waitFor();
}

async function confirmDialog(tab, title, screenshot) {
  const dialog = tab.getByRole('dialog', {name:title, exact:true});
  await dialog.waitFor();
  assert(await dialog.evaluate(el => {
    const r = el.getBoundingClientRect();
    const note = el.querySelector('p').getBoundingClientRect();
    return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight &&
      el.querySelector('h2').getBoundingClientRect().bottom <= note.top &&
      document.activeElement === el.querySelector('input[type=checkbox]') &&
      !document.activeElement.checked && el.querySelector('[value=confirm]').disabled &&
      Array.from(el.querySelectorAll('button')).every(button => {
        const b = button.getBoundingClientRect();
        return b.top >= note.bottom && button.contains(document.elementFromPoint(b.x+b.width/2,b.y+b.height/2));
      });
  }), 'confirmation content and keyboard focus');
  await tab.screenshot({path:join(report,screenshot+'.png')});
  return dialog;
}

async function createFile(sessionId, name, allowed) {
  const result = await rsiApi(page,protocols.files,'files','create',2,'mutation',{
    target:sessionId,input:{path:name,kind:'file',content_base64:null,create_parents:false},
  });
  const exists = await access(join(service.workspace,name)).then(() => true, error => {
    if (error.code === 'ENOENT') return false;
    throw error;
  });
  assert.equal(result.status, allowed ? 200 : 422);
  if (allowed) assert.equal(result.body.body.path,name);
  else assert(result.rawText.includes('read_only'));
  assert.equal(exists,allowed);
  writes.push({name, status:result.status, exists});
}

try {
  service = await startService({defaultWorkspace:true, binary:paired.binary,assets:paired.assets,report,localWeb:true,foregroundHost:true});
  browser = await launchWorkbenchBrowser();
  const context = await browser.newContext({locale:'en-US',hasTouch:true,viewport:{width:1440,height:900},reducedMotion:'reduce'});
  context.setDefaultTimeout(15_000);
  context.on('page', tab => tab.on('pageerror', error => errors.push(error.name)));
  page = await context.newPage();
  await connectWithLocalLaunch(page,service.launchUrl);
  const workspace = await fixtureDefaultWorkspace(page, service.home);
  const trigger = page.locator(accessButton);
  const prompt = page.locator('[data-composer-input]');
  await prompt.fill('Keep this private draft');
  await trigger.waitFor();
  assert.equal(await trigger.getAttribute('data-permission'),'workspace-write');
  const auto = page.locator(permission('auto'));
  const draftTop = await prompt.evaluate(el => el.getBoundingClientRect().top);
  await trigger.press('Enter');
  const workspaceWrite = page.locator(permission('workspace-write'));
  await workspaceWrite.waitFor();
  await waitUntil(() => workspaceWrite.evaluate(el => document.activeElement === el),
    'default permission focused on the blank composer');
  assert.equal(await page.locator('[data-permission-preset][aria-checked=true]').count(),1);
  assert.equal(await auto.count(), 0);
  assert.deepEqual(await page.locator('[data-permission-preset] svg').evaluateAll(all=>all.map(el=>el.dataset.icon)),
    ['shield-check','shield-write','shield-alert']);
  await page.screenshot({path:join(report,'private-permissions.png')});
  const privateMenu = page.locator('.rsi-permission-menu:popover-open');
  for (const [width,height] of [[390,844],[320,260],[1440,900]]) {
    await page.setViewportSize({width,height});
    const inset = await privateMenu.evaluate(async el => {
      await new Promise(requestAnimationFrame);
      const {left,top,right,bottom} = el.getBoundingClientRect();
      return Math.min(left,top,innerWidth-right,innerHeight-bottom);
    });
    assert.ok(inset >= 11.99, 'Permission menu window clearance ' + inset);
    await page.keyboard.press('End');
    await waitUntil(() => privateMenu.locator('button').last().evaluate(el => {
      const {left,top,width,height} = el.getBoundingClientRect();
      return el === document.activeElement && el.contains(document.elementFromPoint(left+width/2, top+height/2));
    }), 'last permission is keyboard reachable');
  }
  await page.keyboard.press('Escape');
  assert(await trigger.evaluate(el => el === document.activeElement));
  await trigger.click();
  await page.locator(permission('danger-full-access')).click();
  const early = await confirmDialog(page,'Enable Full access?','private-confirm');
  await early.locator('[value=cancel]').click();
  assert.equal(await page.locator('[data-action=conversation-actions]:visible').count(),0);
  assert.equal(await prompt.evaluate(el => el.getBoundingClientRect().top),draftTop);
  await trigger.click();
  await page.locator(permission('read-only')).click();
  await selected(page,'read-only');
  assert.equal(await prompt.evaluate(field => field.value),'Keep this private draft');
  const shared = await rsiApi(page,protocols.navigation,'navigation','query',6,'read',{
    filter:{query:'',archived:false,workspace:{kind:'all'}},after:null,
  });
  assert.equal(shared.status,200);
  assert.equal(shared.body.entries.length,0);
  await prompt.fill('');
  await trigger.click();
  await page.locator(permission('workspace-write')).click();
  await selected(page,'workspace-write');
  const initial = await trigger.getAttribute('data-permission');
  assert.equal(await page.locator('[data-permission-preset]').count(), 0);
  assert.equal(initial,'workspace-write');
  const second = await context.newPage();
  await second.goto(service.origin);
  await waitForWorkbench(second);
  await openSidebarSettings(second);
  const other = second.locator(setting);
  await other.waitFor();
  assert.equal(await other.inputValue(),initial);

  async function hintContrast(colorScheme) {
    await emulateTheme(page, colorScheme);
    const [textColor, placeholderColor, bg] = await prompt.evaluate(input => {
      const hint = getComputedStyle(input, '::after');
      if (!hint.content || hint.content === 'none' || hint.content === '""') {
        throw new Error('Expected a visible hint in the empty composer');
      }
      return [getComputedStyle(input).color, hint.color,
        getComputedStyle(input.closest('.rsi-composer')).backgroundColor];
    });
    assert.ok(colorContrast(textColor, bg) >= 4.5, String(colorContrast(textColor, bg)));
    const contrast = colorContrast(placeholderColor, bg);
    assert.ok(contrast >= 4.5, String(contrast));
    return contrast;
  }
  const compact = [];
  const model = page.locator('[data-action=model-options]');
  const bar = page.locator('.rsi-composer-bar');
  const controls = ['composer-actions', 'permission-options', 'model-options', 'send-prompt'];
  for (const width of [320,390]) {
    await page.setViewportSize({width,height:844});
    const row = await bar.evaluate((el, actions) => actions.map(action => {
      const b = el.querySelector('[data-action="' + action + '"]');
      const {x,y,width,height} = b.getBoundingClientRect();
      return {action,x,y,width,height};
    }),controls);
    assert.ok(row.every(b => b.width >= 44 && b.height >= 44 && b.x >= 0 &&
      b.x + b.width <= width && Math.abs(b.y - row[0].y) <= 1),JSON.stringify(row));
    assert.equal(await bar.evaluate(el => el.scrollWidth <= el.clientWidth),true);
    assert.equal(await trigger.getAttribute('aria-label'),'Permission mode · Workspace Write');
    assert.ok((await model.getAttribute('aria-label')).includes(await model.textContent()));
    await trigger.locator('[data-icon=shield-write]').waitFor();
    const caption = model.locator('.rsi-model-label > :first-child');
    assert(await caption.evaluate(el => el.clientWidth > 0 && el.scrollWidth <= el.clientWidth),
      'the fixture model fits beside permission and send at ' + width);
    assert(await model.locator('[data-icon=models]').isHidden());
    compact.push({width,row});
    await page.screenshot({path:join(report,'composer-' + width + '.png')});
  }
  const light = await hintContrast('light');
  await model.press('Enter');
  await page.locator('.rsi-model-menu:popover-open').waitFor();
  await page.keyboard.press('Escape');
  assert.ok(await model.evaluate(el => document.activeElement === el));
  const dark = await hintContrast('dark');
  await trigger.press('Enter');
  const option = page.locator(permission('workspace-write'));
  await waitUntil(() => option.evaluate(el => document.activeElement === el),'current permission focused');
  await page.keyboard.press('End');
  assert.equal(await auto.count(), 0);
  assert(await page.locator(permission('danger-full-access')).evaluate(el => el === document.activeElement));
  await page.keyboard.press('Enter');
  const confirm = await confirmDialog(page,'Enable Full access?','current-confirm');
  await page.keyboard.press('Escape');
  await confirm.waitFor({state:'hidden'});
  await selected(page,initial);
  assert(await trigger.evaluate(el => document.activeElement === el));
  await prompt.fill('/permission');
  const suggestion = page.locator('[data-trigger-kind=command]').filter({hasText:'/permission'});
  await suggestion.click();
  await page.locator(permission('read-only')).waitFor();
  await page.screenshot({path:join(report,'permission-menu.png')});
  await page.locator(permission('read-only')).click();
  await selected(page,'read-only');
  await trigger.locator('[data-icon=shield-check]').waitFor();
  assert.equal(await trigger.getAttribute('aria-label'),'Permission mode · Read Only');
  assert.equal(await prompt.evaluate(field => field.value),'');
  await trigger.click();
  await page.locator(permission('workspace-write')).click();
  await selected(page,'workspace-write');
  await page.setViewportSize({width:1440,height:900});
  await emulateTheme(page, 'light');
  await openSidebarSettings(page);
  const owner = page.locator(setting);
  assert.equal(await owner.inputValue(),initial);
  await owner.selectOption('danger-full-access');
  const future = await confirmDialog(page,'Enable Full access for new sessions?','future-confirm');
  await page.keyboard.press('Escape');
  await future.waitFor({state:'hidden'});
  assert.equal(await owner.inputValue(),initial);
  await other.selectOption('danger-full-access');
  const stale = await confirmDialog(second,'Enable Full access for new sessions?','stale-confirm');
  await owner.selectOption('read-only');
  await page.getByText('Default permission saved.',{exact:true}).waitFor();
  assert.equal(await owner.inputValue(),'read-only');
  await stale.locator('input').first().check();
  await second.locator('[data-action=confirm-full-access]').click();
  await second.getByText('The default changed elsewhere.',{exact:false}).waitFor();
  assert.equal(await other.inputValue(),'read-only');
  await second.screenshot({path:join(report,'conflict.png')});
  await second.locator('[data-action=close-settings]').click();
  await page.locator('[data-action=close-settings]').click();
  await selected(page,'workspace-write');
  await prompt.fill('Report readiness.');
  await page.locator('[data-action=send-prompt]').click();
  const current = page.locator('.rsi-session-item.is-active');
  await current.waitFor();
  const sessionId = await current.getAttribute('data-session-id');
  await waitUntil(() => isSessionSettled(page,sessionId),'published Session');
  await createFile(sessionId,'current.txt',true);
  await trigger.click();
  await page.locator(permission('read-only')).click();
  await selected(page,'read-only');
  await createFile(sessionId,'denied.txt',false);
  await switchAutoReview(page,true);
  const closePlugins = page.locator('[data-action=close-plugins]');
  await closePlugins.click();
  await selected(page,'read-only');
  await trigger.click();
  await auto.locator('[data-icon=shield-auto]').waitFor();
  await auto.click();
  const pending = await confirmDialog(page,'Use Auto for this session?', 'review-before-disable');
  await pending.locator('input').first().check();
  await pending.locator('[name=skip_confirmation]').check();
  await switchAutoReview(second, false);
  await pending.waitFor({state:'hidden'});
  await selected(page,'read-only');
  await trigger.click();
  await page.locator(permission('read-only')).waitFor();
  assert.equal(await auto.count(), 0);
  await page.keyboard.press('Escape');
  await second.close();
  await switchAutoReview(page, true);
  await closePlugins.click();
  await trigger.click();
  await auto.click();
  const review = await confirmDialog(page,'Use Auto for this session?', 'review-confirm');
  await page.keyboard.press('Space');
  await review.locator('[data-action=confirm-auto-review]').click();
  await selected(page,'auto');
  await trigger.locator('[data-icon=shield-auto]').waitFor();
  await page.setViewportSize({width:320,height:844});
  assert.equal(await trigger.getAttribute('aria-label'),'Permission mode · Auto');
  assert.equal(await trigger.innerText(), '', 'Auto uses its distinctive shield in the compact picker');
  await page.screenshot({path:join(report,'auto-320.png')});
  await page.setViewportSize({width:1440,height:900});
  await trigger.click();
  await page.locator(permission('danger-full-access')).click();
  await page.locator('.rsi-risk-acknowledgement input').first().check();
  await page.locator('[data-action=confirm-full-access]').click();
  await selected(page,'danger-full-access');
  await page.locator('[data-action=new-session]').click();
  await selected(page,'read-only');
  await trigger.click();
  assert.equal(await auto.getAttribute('aria-checked'),'false');
  await page.keyboard.press('Escape');
  await service.restart();
  await connectWithLocalLaunch(page,service.launchUrl);
  await openWorkspaceSession(page, workspace, sessionId);
  await selected(page,'danger-full-access');
  await trigger.click();
  const full = page.locator(permission('danger-full-access'));
  await waitUntil(() => full.evaluate(el => el === document.activeElement),'restored permission focused');
  assert.equal(await full.getAttribute('aria-checked'),'true');
  assert.equal(await auto.getAttribute('aria-checked'),'false');
  await page.keyboard.press('Escape');
  await switchAutoReview(page,false);
  await closePlugins.click();
  await selected(page,'danger-full-access');
  await trigger.press('Enter');
  await waitUntil(() => full.evaluate(el => el === document.activeElement),'explicit mode preserved');
  assert.equal(await auto.count(), 0);
  await page.keyboard.press('Escape');
  await privateMenu.waitFor({state:'hidden'});
  assert(await trigger.evaluate(el => el === document.activeElement));
  await page.setViewportSize({width:390,height:844});
  await trigger.locator('[data-icon=shield-alert]').waitFor();
  assert.equal(await trigger.getAttribute('aria-label'),'Permission mode · Full access');
  const meter = page.locator('.rsi-stat-dock [data-context-meter]');
  await meter.waitFor();
  const contextControl = await meter.evaluate(el => {
    const box = target => {
      const {x,y,width,height,bottom} = target.getBoundingClientRect();
      const hit = [2,height/2,height-2].every(dy => target.contains(document.elementFromPoint(x+width/2,y+dy)));
      return {x,y,width,height,bottom,hit};
    };
    return {
      meter:box(el),composer:box(document.querySelector('.rsi-composer')),
      input:box(document.querySelector('[data-composer-input]')),
      actions:[...document.querySelectorAll('.rsi-composer-bar button:not([hidden])')]
        .filter(button => button.checkVisibility()).map(box),
      stats:[...document.querySelectorAll('.rsi-stat-dock button:not([hidden])')]
        .filter(button => button.checkVisibility()).map(box),
    };
  });
  const {input,actions,stats,composer} = contextControl;
  assert.ok(input.hit && input.height >= 44 && contextControl.meter.y >= composer.bottom);
  for (const [i,t] of actions.entries()) {
    assert.ok(t.hit && t.width >= 44 && t.height >= 44 && t.x >= 0 && t.x + t.width <= 390 &&
      t.bottom <= 844 && input.bottom <= t.y,JSON.stringify(t));
    for (const other of actions.slice(0,i)) {
      assert.ok(t.x >= other.x+other.width || t.y >= other.bottom, JSON.stringify([t,other]));
    }
  }
  for (const [i,t] of stats.entries()) {
    assert.ok(t.hit && t.height >= 20 && t.x >= 0 && t.x + t.width <= 390 &&
      t.bottom <= 844 && composer.bottom <= t.y,JSON.stringify(t));
    for (const other of stats.slice(0,i)) {
      assert.ok(t.x >= other.x+other.width || t.y >= other.bottom, JSON.stringify([t,other]));
    }
  }
  const send = page.locator('[data-action=send-prompt]');
  const sendBox = await send.boundingBox();
  assert.ok(sendBox.y - input.bottom <= 1 && contextControl.meter.y - composer.bottom <= 6,
    'no extra rows or padding between touch targets');
  const gaps = [];
  for (const width of [320, 390]) {
    await page.setViewportSize({width,height:844});
    const gap = await bar.evaluate(row => {
      const left = row.querySelector('[data-action=permission-options]').getBoundingClientRect().right;
      const right = row.querySelector('[data-action=model-options]').getBoundingClientRect().left;
      return {left,right,y:row.closest('.rsi-composer').getBoundingClientRect().bottom - 4};
    });
    assert.ok(gap.right - gap.left >= 6, JSON.stringify(gap));
    for (const x of new Set([gap.left+3, (gap.left+gap.right)/2, gap.right-3])) {
      await prompt.evaluate(el => el.blur());
      await page.touchscreen.tap(x, gap.y);
      assert.ok(await prompt.evaluate(node => node === document.activeElement),
        'tapping inside the composer gap must focus the editor at ' + x);
    }
    gaps.push({width,...gap});
  }
  await prompt.press('Tab');
  await page.keyboard.press('Shift+Tab');
  assert.ok(await prompt.evaluate(node => node === document.activeElement &&
    getComputedStyle(node).outlineStyle === 'none' &&
    getComputedStyle(node.closest('.rsi-composer')).outlineStyle === 'none'));
  await page.screenshot({path:join(report,'composer-restored.png')});
  await page.setViewportSize({width:320,height:418});
  await prompt.fill('Review an example\n'.repeat(24));
  const lastAction = page.locator('.rsi-transcript [data-turn-tail] .rsi-message-action:visible').last();
  await lastAction.focus();
  await lastAction.scrollIntoViewIfNeeded();
  assert.ok(await lastAction.evaluate(node => {
    const scroll = node.closest('.rsi-scroll-body');
    const viewport = scroll.getBoundingClientRect();
    const seat = scroll.querySelector('.rsi-composer-seat').getBoundingClientRect();
    const box = node.getBoundingClientRect();
    return scroll.scrollHeight > scroll.clientHeight && box.y >= viewport.y &&
      box.bottom <= Math.min(viewport.bottom, seat.top) && [box.top+2,box.bottom-2]
        .every(y => node.contains(document.elementFromPoint(box.x+box.width/2,y)));
  }), 'keyboard can reach the final action above the fade with a full editor');
  assert.ok(await send.evaluate(node => node.getBoundingClientRect().bottom <= innerHeight));
  await page.screenshot({path:join(report,'composer-short.png')});
  await prompt.fill('');
  await page.setViewportSize({width:1440,height:900});
  assert.equal(await trigger.innerText(),'Full access');
  await page.locator('[data-session-panel][data-mode=docked] [data-action=session-details]').click();
  await page.locator('[data-session-sandbox=danger-full-access]').waitFor();
  await page.screenshot({path:join(report,'restored.png')});
  await page.keyboard.press('Escape');
  await page.locator('[data-action=new-session]').click();
  await selected(page,'read-only');
  assert.deepEqual(errors,[]);
  await writeBrowserResult(join(report,'result.json'), browser, {
    platform:process.platform,compact,contrast:{light,dark},initial,restored:'danger-full-access',
    privateDraftPreserved:true,firstSelection:'read-only',sharedAfterChoice:shared.body.entries.length,
    reviewed:'auto',withdrawnByPeer:true,disabledAuto:'danger-full-access',newSession:'read-only',contextControl,gaps,cancelCurrent:true,cancelFuture:true,conflict:true,keyboard:true,writes,
  });
} catch (error) {
  if (page) await page.screenshot({path:join(report,'failed.png')}).catch(() => {});
  throw error;
} finally {
  await browser?.close();
  await service?.close();
  await closePaired();
}
