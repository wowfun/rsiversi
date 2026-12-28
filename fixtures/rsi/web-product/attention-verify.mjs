import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  connectWithDeviceReceipt, fixtureDefaultWorkspace, launchBrowserOptions, protocols,
  rsiApi, waitForWorkbench, writeBrowserResult,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a new report directory');
await mkdir(report, {recursive:true});
const follow = '/attention/follow/1/stream';
const mark = '/attention/mark/1/mutation';
const status = (page, kind) => page.locator('.rsi-session-item.is-active .rsi-badge-attention' +
  (kind ? '[data-status="' + kind + '"]' : ''));
const row = page => page.locator('.rsi-session-item.is-active');
const feed = page => page.locator('[data-conversation-scroll]');

function track(page) {
  let lastId;
  const counts = {opened:0, cancelled:0, closed:0, marks:[],
    exitCancel(id) {
      assert.equal(id, lastId, 'page exit must cancel this tab’s exact stream');
      if (this.active) this.cancelled++;
    },
    get active() { return this.opened - this.cancelled - this.closed; },
  };
  page.on('websocket', socket => {
    let stream;
    socket.on('framesent', ({payload}) => {
      if (typeof payload !== 'string') return;
      const separator = payload.indexOf('\n');
      const [kind, id, route] = payload.slice(0, separator).split(':', 3);
      if (kind === '01' && route.endsWith(follow)) {
        assert.equal(payload.slice(separator + 1), 'null');
        assert.equal(counts.active, 0);
        lastId = stream = id;
        counts.opened++;
      } else if (kind === '01' && route.endsWith(mark)) {
        const {action, position} = JSON.parse(payload.slice(separator + 1));
        counts.marks.push({action, sequence:position.sequence});
      } else if (kind === '07' && stream === id) {
        stream = undefined;
        counts.cancelled++;
      }
    });
    socket.on('close', () => {
      if (stream) {
        counts.closed++;
      }
    });
  });
  return counts;
}

async function realFocus(context, page) {
  const session = await context.newCDPSession(page);
  await session.send('Emulation.setFocusEmulationEnabled', {enabled:false});
}

async function menu(page, action) {
  await row(page).click({button:'right'});
  await page.locator('[data-menu-action="mark-' + action + '"]').click();
}

let browser, service, reader, peer;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, defaultWorkspace:true});
  browser = await chromium.launch(launchBrowserOptions({channel:'chromium'}));
  const context = await browser.newContext({locale:'en', ignoreHTTPSErrors:true, viewport:{width:1440,height:900}});
  context.setDefaultTimeout(10_000);
  reader = await context.newPage();
  const first = track(reader);
  await reader.addInitScript(follow => {
    let id;
    const released = new BroadcastChannel('fixture-page-exit');
    const send = WebSocket.prototype.send;
    WebSocket.prototype.send = function(frame) {
      const result = send.call(this, frame);
      if (typeof frame === 'string') {
        if (frame.startsWith('01:') && frame.includes(follow)) id = frame.split(':', 2)[1];
        if (this.readyState === WebSocket.OPEN && id && frame === '07:' + id + '\n') {
          released.postMessage({id});
        }
      }
      return result;
    };
  }, follow);
  await connectWithDeviceReceipt(reader, service.origin, service.register('Reading positions'));
  await fixtureDefaultWorkspace(reader, service.home);
  await reader.locator('[data-composer-input]').fill('UI Goal hold\n' + 'A line of notes.\n'.repeat(80));
  await reader.locator('[data-action="send-prompt"]').click();
  await status(reader, 'running').waitFor();
  const sid = await row(reader).getAttribute('data-session-id');
  await feed(reader).getByText(/Waiting for fixture release/).waitFor();

  peer = await context.newPage();
  const second = track(peer);
  await peer.addInitScript(mark => {
    globalThis.WebSocket = class extends WebSocket {
      constructor(...args) {
        super(...args);
        this.addEventListener('message', event => {
          if (!this.pending || typeof event.data !== 'string' ||
              event.data.split('\n', 1)[0].split(':')[1] !== this.pending) return;
          event.stopImmediatePropagation();
          this.close();
        });
      }
      send(frame) {
        if (globalThis.dropNextMark && typeof frame === 'string' && frame.startsWith('01:') && frame.includes(mark)) {
          globalThis.dropNextMark = false;
          this.pending = frame.split(':', 2)[1];
        }
        super.send(frame);
      }
    };
  }, mark);
  await peer.goto(service.origin);
  await waitForWorkbench(peer);
  await peer.locator('[data-session-id="' + sid + '"]').click();
  await status(peer, 'running').waitFor();
  await realFocus(context, reader);
  await realFocus(context, peer);
  const outside = await context.newPage();
  await outside.bringToFront();
  for (const tab of [reader, peer]) await tab.waitForFunction(() => !document.hasFocus());
  service.provider.release('UI Goal hold');
  for (const tab of [reader, peer]) {
    await status(tab, 'unread').waitFor();
    await feed(tab).getByText(/Fixture released the model stream/).waitFor();
  }
  await peer.screenshot({path:join(report,'background.png')});
  const read = async () => {
    const reply = await rsiApi(peer, protocols.navigation, 'attention', 'read', 1, 'read', {});
    assert.equal(reply.status, 200);
    return reply.body;
  };
  const page = await read();
  const {position, reading} = page.entries.find(entry => entry.position.conversation.id === sid);
  assert.equal(reading.unseen, true);
  const fences = [];
  for (const invalid of [
    {position, host_epoch:page.host_epoch.replace(/^./, c => c === '0' ? '1' : '0')},
    {position:{...position, sequence:String(BigInt(position.sequence)+1n)}, host_epoch:page.host_epoch},
  ]) {
    const reply = await rsiApi(peer, protocols.navigation, 'attention', 'mark', 1, 'mutation', {action:'read', ...invalid});
    assert(reply.status >= 400, 'Host must reject invalid reading positions');
    fences.push(reply.status);
    assert.deepEqual(await read(), page);
  }
  assert.deepEqual(first.marks, []);
  assert.deepEqual(second.marks, []);
  const remaining = await feed(reader).evaluate(el => {
    el.scrollTop = 0;
    return el.scrollHeight - el.clientHeight;
  });
  assert(remaining > 1, 'must start outside the bottom of the rendered chat');
  await reader.bringToFront();
  await reader.waitForFunction(() => document.hasFocus());
  await reader.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.deepEqual(first.marks, []);
  await feed(reader).evaluate(el => { el.scrollTop = el.scrollHeight; });
  for (const tab of [reader, peer]) await status(tab).waitFor({state:'hidden'});
  assert.deepEqual(first.marks, [{action:'acknowledge', sequence:position.sequence}]);
  assert.deepEqual(second.marks, []);
  await menu(reader, 'unread');
  for (const tab of [reader, peer]) await status(tab, 'unread').waitFor();
  await peer.bringToFront();
  await peer.locator('[data-composer-input]').fill('Keep the manual reminder');
  await peer.locator('[data-action="send-prompt"]').click();
  await feed(peer).getByText(/Reviewed: Keep the manual reminder/).waitFor();
  await waitUntil(() => second.marks.length > 0, 'second completion acknowledged');
  const receipt = second.marks[0];
  assert.equal(receipt.action,'acknowledge');
  assert(BigInt(receipt.sequence) > BigInt(position.sequence));
  await waitUntil(async () => {
    const entry = (await read()).entries[0];
    return entry?.position.sequence === receipt.sequence && entry.reading.manual && !entry.reading.unseen;
  }, 'manual reminder preserved');
  for (const tab of [reader, peer]) await status(tab, 'unread').waitFor();
  await peer.screenshot({path:join(report,'reminder.png')});
  await menu(peer, 'read');
  for (const tab of [reader, peer]) await status(tab).waitFor({state:'hidden'});
  assert.deepEqual(second.marks[1], {action:'read',sequence:receipt.sequence});

  // Lose a real mutation response after the Host has handled it.
  await peer.evaluate(() => { globalThis.dropNextMark = true; });
  await menu(peer, 'unread');
  await waitUntil(() => second.opened === 2, 'fresh subscription after uncertain receipt');
  await status(peer, 'unread').waitFor();
  await peer.getByText(/Couldn’t confirm the read status/).waitFor();
  assert.deepEqual(second.marks.map(entry => entry.action), ['acknowledge','read','unread']);
  assert.equal((await read()).entries[0].reading.manual, true);
  // Chrome may tear down the DevTools target before forwarding pagehide
  // traffic. Observe the successful cancel send from the surviving tab.
  await peer.evaluate(() => {
    const channel = new BroadcastChannel('fixture-page-exit');
    globalThis.cancelled = new Promise(resolve => {
      channel.onmessage = event => { channel.close(); resolve(event.data.id); };
    });
  });
  await reader.close({runBeforeUnload:true});
  const cancelled = await peer.evaluate(() => Promise.race([
    globalThis.cancelled, new Promise(resolve => setTimeout(() => resolve(null), 5000)),
  ]));
  assert(cancelled);
  first.exitCancel(cancelled);
  assert.equal(first.active, 0);
  assert.equal(first.opened, 1);
  await peer.locator('[data-action="footer-menu"]').click();
  await peer.locator('[data-action="logout"]').click();
  await peer.locator('#receipt').waitFor();
  await waitUntil(() => second.active === 0, 'sign-out');
  await writeBrowserResult(join(report,'result.json'), browser, {
    provider:'isolated', tabs:[first,second], exit_cancel_sent:true, rejected:fences, scroll_distance:remaining,
    background_unread:true, manual_survived:true, lost_reply_no_replay:true,
  });
} catch (error) {
  for (const [index,tab] of [reader,peer].entries()) {
    if (tab && !tab.isClosed()) await tab.screenshot({path:join(report,'failure-' + index + '.png')}).catch(() => {});
  }
  throw error;
} finally {
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
