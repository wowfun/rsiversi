import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import jsQR from 'jsqr';
import {paired, closePaired} from './paired-env.mjs';
import {startService} from './service.mjs';
import { openSidebarSettings,connectWithLocalLaunch, launchWorkbenchBrowser, writeBrowserResult, protocols, readCallerIdentity, registerWorkspace, rsiApi, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
const route = '/api/v2/browser-pairing';
const results = [];
const browser = await launchWorkbenchBrowser();

async function remotePanel(page) {
  await openSidebarSettings(page);
  await page.getByRole('tab', {name:/^(Remote connection|远程连接)$/}).click();
  const panel = page.locator('.rsi-remote');
  await panel.waitFor();
  return panel;
}

async function invitation(panel) {
  await panel.locator('[data-action="create-qr"]').click();
  const canvas = panel.locator('canvas');
  await canvas.waitFor();
  const {pixels, width, height} = await canvas.evaluate(el => ({
    width:el.width, height:el.height,
    pixels:Array.from(el.getContext('2d').getImageData(0, 0, el.width, el.height).data),
  }));
  const decoded = jsQR(Uint8ClampedArray.from(pixels), width, height);
  assert(decoded, 'a separate QR reader must decode the displayed image');
  const code = await panel.locator('strong').textContent();
  assert(/^[0-9]{6}$/.test(code));
  assert(decoded.data === await panel.locator('code').textContent() + '/#rsi-pair=' + code);
  return {url:decoded.data, code};
}

async function openInvitation(page, invite) {
  await page.goto(invite.url);
  await page.locator('#pair-form').waitFor();
  await page.waitForFunction(() => !location.hash);
  assert(!new URL(page.url()).hash);
  assert(await page.locator('#pair-code').inputValue() === invite.code);
  assert(await page.locator('#receipt').isVisible());
}

async function exchange(page, action) {
  const response = page.waitForResponse(res => res.url().endsWith(route) &&
    res.request().headers()['x-rsi-pairing-action'] === action);
  await page.locator(action === 'cancel' ? '#pair-cancel' : '#pair-form button').click();
  const res = await response;
  assert.equal(res.status(), 200);
  assert(res.headers()['cache-control'].includes('no-store'));
  const data = await res.json();
  assert.deepEqual(Object.keys(data).sort(), data.status === 'pending' ? ['confirmation','status'] : ['status']);
  if (data.status === 'pending') {
    await page.waitForFunction(code => document.getElementById('pair-number').textContent === code, data.confirmation);
  }
  return data.status;
}

async function exercise(locale, width, height, colorScheme) {
  const dir = join(report, locale);
  await mkdir(dir, {recursive:true});
  const service = await startService({binary:paired.binary, assets:paired.assets, report:dir, localWeb:true});
  const contexts = [];
  async function open(userAgent) {
    const context = await browser.newContext({viewport:{width,height}, hasTouch:width < 500, locale, colorScheme, userAgent});
    contexts.push(context);
    const page = await context.newPage();
    page.setDefaultTimeout(15_000);
    return page;
  }
  try {
    const phone = width < 500
      ? 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 CriOS/137.0.7151.79 Mobile/15E148 Safari/604.1'
      : undefined;
    const [owner, first, second] = await Promise.all([open(phone), open(), open()]);
    let observation;
    let subscribed = 0;
    let closed = 0;
    let statusReads = 0;
    owner.on('websocket', socket => socket.on('framesent', ({payload}) => {
      if (typeof payload !== 'string') return;
      const header = payload.split('\n', 1)[0];
      if (header.endsWith('/browser-pairing/observe/1/stream')) {
        observation = header.split(':', 2)[1];
        subscribed++;
      }
      if (header.endsWith('/browser-pairing/status/1/read')) statusReads++;
      if (header === '07:' + observation) closed++;
    }));
    await owner.addInitScript(() => {
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function(frame) {
        if (typeof frame === "string" && frame.split("\n",1)[0].endsWith("/browser-pairing/observe/1/stream")) {
          window.disconnectOwner = () => this.close();
          WebSocket.prototype.send = send;
        }
        return send.call(this, frame);
      };
      Object.defineProperty(navigator, 'clipboard', {value:{
        async writeText(text) {
          if (window.denyCopy) throw new Error('clipboard access denied');
          if (window.deferCopy) await new Promise(resolve => { window.finishCopy = resolve; });
          window.copiedAddress = text;
        },
      }});
    });
    await connectWithLocalLaunch(owner, service.launchUrl);
    const target = await registerWorkspace(owner, service.workspace);
    const ownerId = (await readCallerIdentity(owner)).deviceId;
    const panel = await remotePanel(owner);
    const field = panel.locator('[data-action="create-qr"]');
    await field.waitFor();
    await owner.setViewportSize({width:390, height:844});
    const targets = await owner.locator('.rsi-settings-navigation button:visible').evaluateAll(buttons =>
      buttons.map(button => {
        const {left, right, width, height} = button.getBoundingClientRect();
        return {label:button.textContent, selected:button.getAttribute('aria-selected') === 'true', left, right, width, height, clipped:button.scrollWidth > button.clientWidth};
      }));
    assert(targets.length >= 5 && targets.every(({width, height, clipped, selected, left, right}) =>
      width >= 108 && height >= 44 && !clipped && (!selected || (left >= -1 && right <= 391))), JSON.stringify(targets));
    const originBox = await panel.locator('code').boundingBox();
    const copyBox = await panel.getByRole('button', {name:/^(Copy address|复制地址)$/}).boundingBox();
    const inviteBox = await field.boundingBox();
    assert(originBox && copyBox && inviteBox && copyBox.y >= originBox.y + originBox.height &&
      copyBox.y === inviteBox.y && copyBox.x + copyBox.width <= inviteBox.x &&
      [copyBox, inviteBox].every(rect => rect.width >= 44 && rect.height >= 44 && rect.x + rect.width <= 390),
    JSON.stringify({originBox, copyBox, inviteBox}));
    await owner.setViewportSize({width:280, height:480});
    assert(await panel.locator('.rsi-remote-address button').evaluateAll(([copy, invite]) => {
      const a = copy.getBoundingClientRect();
      const b = invite.getBoundingClientRect();
      return a.y === b.y && a.right <= b.left && b.right <= innerWidth &&
        [copy,invite].every(button => button.clientWidth >= button.scrollWidth && button.clientHeight >= button.scrollHeight);
    }), 'Compact address actions must remain legible on one row');
    await owner.setViewportSize({width, height});
    const loopback = panel.getByRole('note');
    assert(await loopback.isVisible());
    assert((await loopback.textContent()).match(/cannot be used to sign in from another device|无法用于跨设备登录/i));
    assert.equal(await panel.getByRole('combobox').count(), 0);
    assert(await panel.locator('code').textContent() === service.origin);
    const devices = panel.getByRole('list', {name:/^(Device management|设备管理)$/});
    const local = devices.getByRole('listitem').filter({hasText:/This device|当前设备/});
    assert(await local.isVisible());
    const since = local.locator("time");
    const initial = await since.getAttribute("datetime");
    assert.ok(Number.isFinite(Date.parse(initial)));
    await owner.evaluate(() => window.disconnectOwner());
    await local.locator(`time:not([datetime="${initial}"])`).waitFor();
    const current = await since.getAttribute("datetime");
    assert.ok(Date.parse(current) > Date.parse(initial), "New owner connection must replace its time");
    assert.equal(subscribed, 2);
    assert.equal(await panel.locator('code').textContent(), service.origin);
    if (phone) {
      const name = await local.locator('.rsi-remote-device-name').innerText();
      assert.match(name, /iOS/);
      assert.match(name, /Chrome/);
    }
    assert.equal(await panel.getByRole('button', {name:/^(Refresh|刷新)$/}).count(), 0);
    assert.equal(await local.getByRole('button').count(), 0);
    const copyAddress = async () => {
      const copy = panel.getByRole('button', {name:/^(Copy address|复制地址)$/});
      await copy.press('Enter');
      await panel.getByText(/^(Address copied|地址已复制)$/).waitFor();
      assert(await owner.evaluate(() => window.copiedAddress === location.origin));
      await owner.evaluate(() => { delete window.copiedAddress; });
    };
    await owner.screenshot({path:join(dir,'owner.png')});
    await copyAddress();
    await first.goto(service.origin);
    await first.locator('#pair-code').waitFor();
    await first.screenshot({path:join(dir,'connect.png')});
    assert(await first.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    const invalid = await first.evaluate(async path => {
      const headers = {'x-rsi-pairing-key':'1'.repeat(64), 'x-rsi-pairing-action':'status'};
      const send = async (changes, body) => (await fetch(path, {method:'POST', body, headers:{...headers,...changes}})).status;
      return [
        await send({}),
        await send({'x-rsi-csrf':'1','x-rsi-expected-device':'untrusted'}),
        await send({'x-rsi-csrf':'1','x-rsi-pairing-key':'invalid'}),
        await send({'x-rsi-csrf':'1'}, 'not empty'),
      ];
    }, route);
    assert(invalid.every(code => code === 400 || code === 401));

    const attempts = await invitation(panel);
    await copyAddress();
    const wrong = attempts.code === '123456' ? '654321' : '123456';
    for (let index = 1; index <= 5; index++) {
      await first.locator('#pair-code').fill(wrong);
      assert.equal(await exchange(first,'claim'), index === 5 ? 'exhausted' : 'invalid');
    }
    await panel.locator('[data-state="exhausted"]').waitFor({state:'attached'});
    const cancelled = await invitation(panel);
    const copyLink = panel.getByRole('button', {name:/^(Copy invitation link|复制邀请链接)$/});
    const toast = owner.locator('.rsi-pairing-notice');
    const dismiss = toast.getByRole('button');
    await owner.evaluate(() => { window.denyCopy = true; });
    await copyLink.press('Enter');
    const linkField = panel.getByRole('textbox', {name:/^(Invitation link|邀请链接)$/});
    await linkField.waitFor();
    assert((await linkField.inputValue()) === cancelled.url);
    assert(await linkField.evaluate(el => el.readOnly && el === document.activeElement
      && el.selectionStart === 0 && el.selectionEnd === el.value.length));
    assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await dismiss.click();
    assert(await copyLink.evaluate(el => el === document.activeElement));
    await owner.evaluate(() => { window.denyCopy = false; });
    await copyLink.press('Enter');
    await toast.getByText(/Invitation link copied|邀请链接已复制/).waitFor();
    assert(await owner.evaluate(url => window.copiedAddress === url, cancelled.url));
    assert.equal(await linkField.count(), 0);
    await owner.keyboard.press('Escape');
    await panel.waitFor({state:'detached'});
    await dismiss.waitFor();
    assert(!(await toast.textContent()).includes(cancelled.code));
    await dismiss.click();
    await remotePanel(owner);
    await openInvitation(first, cancelled);
    assert.equal(await exchange(first,'claim'), 'pending');
    assert.equal(await exchange(first,'cancel'), 'cancelled');
    await panel.locator('[data-state="cancelled"]').waitFor({state:'attached'});
    await first.screenshot({path:join(dir,'cancelled.png')});
    assert.equal((await first.context().cookies()).length, 0);

    const invite = await invitation(panel);
    const risk = panel.getByText(/Share only with someone you trust|仅与信任的人分享/);
    await risk.waitFor();
    await copyLink.focus();
    await copyLink.scrollIntoViewIfNeeded();
    assert((await risk.boundingBox()).y < (await copyLink.boundingBox()).y);
    assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await owner.screenshot({path:join(dir,'waiting.png'), mask:[panel.locator('strong'), panel.locator('canvas')]});
    await owner.evaluate(() => { window.deferCopy = true; });
    await copyLink.press('Enter');
    await owner.waitForFunction(() => !!window.finishCopy);
    await owner.keyboard.press('Escape');
    await panel.waitFor({state:'detached'});
    await owner.evaluate(() => window.finishCopy());
    await toast.getByText(/Invitation link copied|邀请链接已复制/).waitFor();
    assert(await owner.evaluate(url => window.copiedAddress === url, invite.url));
    assert(!(await toast.textContent()).includes(invite.code));
    await owner.screenshot({path:join(dir,'copied.png')});
    await dismiss.click();
    await remotePanel(owner);
    await copyLink.waitFor();
    const direct = await open();
    await direct.goto(service.origin);
    assert.equal(await exchange(direct, 'request'), 'pending');
    const directCode = await direct.locator('#pair-number').textContent();
    assert(/^[A-Z2-9]{8}$/.test(directCode));
    const request = panel.locator('[data-state="requested"]');
    await request.waitFor();
    assert.equal(await request.locator('strong').textContent(), directCode);
    assert.equal((await direct.context().cookies()).length, 0);
    assert.equal(await panel.locator('[data-state="waiting"] strong').textContent(), invite.code);
    await request.scrollIntoViewIfNeeded();
    await request.screenshot({path:join(dir,'direct-request.png'),mask:[request.locator('strong')]});
    await direct.screenshot({path:join(dir,'direct-device.png'),mask:[direct.locator('#pair-number')]});
    await request.getByRole('button',{name:/Approve access|批准连接/}).click();
    await waitForWorkbench(direct);
    await request.waitFor({state:'detached'});
    const directId = (await readCallerIdentity(direct)).deviceId;
    assert(directId && directId !== ownerId);
    assert((await direct.context().cookies()).some(cookie => cookie.httpOnly && cookie.sameSite === 'Strict'));
    const autoLabel = panel.getByRole('listitem').filter({hasText:directId.slice(-8)});
    await autoLabel.locator('[data-connected="true"]').waitFor();
    assert.match(await autoLabel.innerText(), browser.browserType().name() === 'firefox' ? /^Firefox/ : /^Chrome/);
    await autoLabel.getByRole('button').click();
    assert(await autoLabel.evaluate(row => row.contains(document.activeElement)));
    const revoked = await rsiApi(owner, protocols.device, 'browser-pairing', 'revoke', 1, 'mutation', {id:directId});
    assert.equal(revoked.status, 200);
    await autoLabel.waitFor({state:'detached'});
    assert(await panel.locator('h3').evaluate(title => document.activeElement === title));
    await direct.close();
    const applicants = [first, second];
    const claims = [0,0];
    for (const [index, page] of applicants.entries()) {
      page.on('request', request => {
        if (request.headers()['x-rsi-pairing-action'] === 'claim') claims[index]++;
      });
      await openInvitation(page, invite);
    }
    assert.deepEqual(claims,[0,0]);
    const answers = await Promise.all(applicants.map(page => exchange(page, 'claim')));
    assert.deepEqual([...answers].sort(), ['pending','used']);
    const accepted = applicants[answers.indexOf('pending')];
    const refused = applicants[answers.indexOf('used')];
    const pending = panel.locator('[data-state="pending"]');
    await pending.waitFor();
    assert.equal(await copyLink.count(), 0);
    assert.equal(await linkField.count(), 0);
    const confirmation = await pending.locator('strong').textContent();
    assert(/^[0-9]{6}$/.test(confirmation));
    assert(confirmation === await accepted.locator('#pair-number').textContent());
    assert.equal((await accepted.context().cookies()).length, 0);
    assert.equal((await refused.context().cookies()).length, 0);
    const approval = pending.getByRole('button', {name:/Approve access|批准连接/});
    await approval.focus();
    const previous = await pending.locator('span').textContent();
    await owner.waitForFunction(text => document.querySelector('.rsi-remote [data-state="pending"] span')?.textContent !== text, previous);
    assert(await approval.evaluate(el => document.activeElement === el));
    await owner.screenshot({path:join(dir,'pending.png'), mask:[pending.locator('strong')]});
    await accepted.screenshot({path:join(dir,'compare.png'), mask:[accepted.locator('#pair-number')]});
    await approval.press('Enter');
    await waitForWorkbench(accepted);
    assert.deepEqual(claims, [1,1]);
    const cookies = await accepted.context().cookies();
    assert(cookies.some(cookie => cookie.httpOnly && cookie.sameSite === 'Strict'));
    assert(await accepted.evaluate(() => !document.cookie && !location.hash));
    const identity = await readCallerIdentity(accepted);
    assert(identity.deviceId && identity.deviceId !== ownerId);
    const denied = await rsiApi(accepted, protocols.device, 'browser-pairing', 'invite', 1, 'mutation', {listener:1});
    assert.equal(denied.status, 401);
    const limits = await rsiApi(accepted, protocols.session, 'session', 'chat-import-limits', 1, 'read', null);
    assert.equal(limits.status, 200);
    assert.equal(limits.body, null);
    const attempted = await rsiApi(accepted, protocols.session, 'session', 'import-chat', 1, 'mutation', {
      workspace_id: target.id, created_at_ms: 1, title: null,
      exchanges: [{asked_at_ms: 1, ended_at_ms: 2, question: 'Probe', reply: {kind: 'missing'}}],
    });
    assert.equal(attempted.status, 401);
    const access = await rsiApi(accepted, protocols.configuration, 'configuration', 'status', 1, 'read', {});
    assert.equal(access.status, 200);
    assert.equal(access.body.allowed, false);
    const shell = await rsiApi(accepted, protocols.settings, 'settings', 'read', 1, 'read', {namespace:'rsi.shell'});
    assert.equal(shell.status, 200);
    const {scope_id, revision} = shell.body;
    const write = await rsiApi(accepted, protocols.settings, 'settings', 'set_fields', 2, 'mutation',
      {namespace:'rsi.shell', expected:{scope_id, revision}, fields:{output_bytes:1000}});
    assert.equal(write.status, 401);
    const workspace = await rsiApi(accepted, protocols.workspaceDefault, 'workspace-default', 'initialize', 4, 'mutation', {});
    assert.equal(workspace.status, 401);
    const location = {kind:'local'};
    const picker = await rsiApi(accepted, protocols.picker, 'directory-picker', 'status', 2, 'read', {location,request:null});
    assert.equal(picker.status,200);
    assert.equal(picker.body.allowed,false);
    const listing = await rsiApi(accepted, protocols.picker, 'directory-picker', 'list', 2, 'read', {location,request:{path:null}});
    assert.equal(listing.status,401);
    assert(await accepted.evaluate(() => !window.__RSI_DESKTOP_INVOKE__ && !window.__TAURI_INTERNALS__ &&
      !document.querySelector('[data-window-action]')));
    const desktop = async (operation, request = null, effect = 'mutation') =>
      rsiApi(accepted, protocols.picker, 'directory-picker', operation, 1, effect, request);
    const catalog = await rsiApi(accepted, protocols.picker, 'directory', 'open-targets', 2, 'read', null);
    assert.equal(catalog.status,200);
    assert.deepEqual(catalog.body, []);
    const nativeDenials = {};
    for (const [operation, request] of [
      ['open-settings', null], ['reveal', service.workspace], ['open-app', {app_id:'file-manager', path:service.workspace}],
    ]) {
      const {status} = await desktop(operation, request);
      assert.equal(status,401,operation);
      nativeDenials[operation] = status;
    }
    const guestPanel = await remotePanel(accepted);
    await guestPanel.getByText(/host computer|在主机上打开设置/).waitFor();
    assert(!await guestPanel.locator('form').isVisible());
    assert.equal(await guestPanel.getByRole('button').count(), 0);
    await accepted.reload();
    await waitForWorkbench(accepted);
    assert((await readCallerIdentity(accepted)).deviceId === identity.deviceId);

    const record = panel.getByRole('listitem').filter({hasText:identity.deviceId.slice(-8)});
    await record.locator('[data-connected="true"]').waitFor();
    await record.screenshot({path:join(dir,'device.png'), mask:[record.locator('small').last()]});
    assert(await panel.locator('button:visible').evaluateAll(buttons => buttons.every(b =>
      b.getBoundingClientRect().height >= 44 && b.getBoundingClientRect().width >= 44)));
    await record.getByRole('button').click();
    const cancel = record.getByRole('button', {name:/^(Cancel|取消)$/});
    assert(await cancel.evaluate(el => document.activeElement === el));
    const online = record.locator('[data-connected="true"]');
    await online.waitFor();
    assert.match(await online.innerText(), browser.browserType().name() === 'firefox' ? /Firefox \d+/ : /Chrome \d+/);
    const another = await accepted.context().newPage();
    await another.goto(service.origin);
    await waitForWorkbench(another);
    await accepted.goto('about:blank');
    assert(await online.isVisible());
    await another.close();
    await record.locator('[data-connected="false"]').waitFor();
    assert(await cancel.evaluate(el => document.activeElement === el));
    await accepted.goto(service.origin);
    await waitForWorkbench(accepted);
    await online.waitFor();
    assert(await cancel.evaluate(el => document.activeElement === el));
    await cancel.click();
    await record.getByRole('button').click();
    await owner.screenshot({path:join(dir,'revoke.png'), mask:[record.locator('small').last()]});
    await record.getByRole('button', {name:/^(Revoke access|确认撤销)$/}).click();
    await record.waitFor({state:'detached'});
    assert(await local.isVisible());
    assert.equal(await panel.locator('ul > li').count(), 1);
    await accepted.reload();
    await accepted.locator('#pair-form').waitFor();
    assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await owner.keyboard.press('Escape');
    await panel.waitFor({state:'detached'});
    assert.deepEqual({subscribed, closed, statusReads}, {subscribed:4, closed:3, statusReads:0});
    results.push({locale, width, height, colorScheme, subscribed, closed, statusReads, ownerReconnected:true, overlappingTabs:true, revokeFocusRetained:true, rejectedRequests:invalid,
      attempts:5, cancellation:true, qrDecoded:true, originOnlyCopies:2, invitationCopies:2, clipboardFallback:true,
      copyAfterClose:true, noLinkWhilePending:true, explicitClaims:claims.length, approvals:2, directPairing:true, directAndQrIndependent:true,
      pendingFocusRetained:true, externalRevokeFocusRestored:true, guestManagement:denied.status, nativeDenials, guestImport:attempted.status, reloaded:true, revoked:true});
  } finally {
    await Promise.all(contexts.map(context => context.close()));
    await service.close();
  }
}

try {
  await exercise('en', 1440, 900, 'light');
  await exercise('zh-CN', 390, 844, 'dark');
  await writeBrowserResult(join(report, 'result.json'), browser, {results});
} finally {
  try { await browser.close(); } finally { await closePaired(); }
}
