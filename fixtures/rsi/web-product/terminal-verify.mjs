import { closePaired, paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { decodeMuxFrame, MuxFrameKind } from '../../../apps/web/src/kernel/mux-client.ts';
import { startService, waitUntil } from './service.mjs';
import {
  chooseConversationAction,
  colorContrast,
  connectWithDeviceReceipt,
  disconnectBrowser,
  isSessionSettled,
  launchBrowserOptions,
  protocols,
  registerWorkspace,
  rsiApi,
  waitForWorkbench,
} from './workbench-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';

const report = process.env.RSI_WEB_REPORT, assets = process.env.RSI_WEB_ASSETS, binary = process.env.RSI_WEB_BINARY;
assert(report && assets && binary, 'explicit isolated inputs required');
await mkdir(report, { recursive: true });
await writeFile(join(report, 'binary.json'), JSON.stringify({ sha256: await paired.sha256() }));

for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!browserNames(process.env.RSI_WEB_BROWSER).includes(name)) continue;
  const directory = join(report, name);
  await mkdir(directory, { recursive: true });
  const browser = await engine.launch(launchBrowserOptions());
  let service, context, page;
  const errors = [];
  const terminal = {subscriptions:0, pages:0, binaryBytes:0};
  try {
    service = await startService({ binary, assets, report: directory });
    context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));
    page.on('websocket', socket => {
      let outputId;
      let pendingItem;
      const recordItem = (body, binaryLength) => {
        if (Object.hasOwn(body, 'text') || body.next_cursor - body.cursor !== binaryLength) {
          errors.push('terminal frame did not carry the exact output bytes');
        }
        terminal.pages++;
        terminal.binaryBytes += binaryLength;
      };
      socket.on('framesent', ({payload}) => {
        let muxId;
        let path;
        if (typeof payload === 'string' && payload.startsWith('01:')) {
          const nl = payload.indexOf('\n');
          const head = nl === -1 ? payload : payload.slice(0, nl);
          const second = head.indexOf(':', 3);
          if (second !== -1) {
            muxId = Number(head.slice(3, second));
            path = head.slice(second + 1);
          }
        } else if (Buffer.isBuffer(payload) && payload[0] === MuxFrameKind.OpenCall) {
          const frame = decodeMuxFrame(payload);
          muxId = frame.muxId;
          path = JSON.parse(Buffer.from(frame.jsonBytes).toString()).path;
        }
        if (path?.endsWith('/session/terminal-output/5/stream')) {
          outputId = muxId;
          terminal.subscriptions++;
        }
      });
      socket.on('framereceived', ({payload}) => {
        if (typeof payload === 'string') {
          if (!payload.startsWith('85:')) return;
          const nl = payload.indexOf('\n');
          if (nl === -1) return;
          const rest = payload.slice(3, nl);
          const colon = rest.indexOf(':');
          const muxId = Number(colon === -1 ? rest : rest.slice(0, colon));
          const binaryLen = colon === -1 ? 0 : Number(rest.slice(colon + 1));
          if (muxId !== outputId) return;
          const { body } = JSON.parse(payload.slice(nl + 1));
          if (binaryLen === 0) {
            recordItem(body, 0);
          } else {
            pendingItem = { body, expected: binaryLen, received: 0 };
          }
          return;
        }
        if (!Buffer.isBuffer(payload)) return;
        if (payload.length >= 5 && payload[0] === MuxFrameKind.BinaryChunk) {
          const muxId = payload.readUInt32BE(1);
          if (muxId !== outputId || !pendingItem) return;
          pendingItem.received += payload.length - 5;
          if (pendingItem.received === pendingItem.expected) {
            const done = pendingItem;
            pendingItem = undefined;
            recordItem(done.body, done.received);
          }
          return;
        }
        if (payload[0] !== MuxFrameKind.StreamItem) return;
        const frame = decodeMuxFrame(payload);
        if (frame.muxId !== outputId) return;
        const { body } = JSON.parse(Buffer.from(frame.jsonBytes).toString());
        recordItem(body, frame.binaryBytes.length);
      });
    });
    await page.addInitScript(() => {
      window.terminalStyleViolations = [];
      document.addEventListener('securitypolicyviolation', event => {
        if (event.effectiveDirective.startsWith('style-src')) {
          window.terminalStyleViolations.push({ directive: event.effectiveDirective, source: event.sourceFile });
        }
      });
    });

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} terminal verification`));
    const ws = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    const sessionId = 'sess_terminal_fixture';
    const opened = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1,
      'mutation', {workspace_id: ws.id, fresh: sessionId, agent_preset_id: null});
    assert.equal(opened.status, 200);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-session-id="${sessionId}"]`).click();

    await chooseConversationAction(page, 'button[data-dock-tab="terminal"]');
    const closeTerminal = page.locator('button[data-action="close-terminal"]');
    const errorBanner = page.locator('.rsi-error-banner:visible');
    await errorBanner.getByText('persist this Session before opening a terminal', {exact:true}).waitFor();
    await errorBanner.getByRole('button').click();
    assert.equal(service.provider.requests.length, 0);

    const prompt = 'Publish the isolated terminal Session';
    await page.locator('textarea[name="prompt"]').fill(prompt);
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({hasText:prompt}).waitFor();
    await waitUntil(() => isSessionSettled(page, sessionId), 'terminal session publication');
    const setupRequests = service.provider.requests.length;
    assert.equal(setupRequests, 1);
    await page.locator('button[data-action="open-terminal"]').click();
    await closeTerminal.or(errorBanner).first().waitFor();
    if (await errorBanner.isVisible()) throw Error(await errorBanner.innerText());

    const tab = page.locator('.rsi-terminal-tab.is-active');
    const identity = await tab.getAttribute('data-terminal-tab');
    const input = page.locator('input[name="terminal-command"]');
    const submit = page.locator('.rsi-terminal-form button[type="submit"]');
    const output = page.locator('[data-testid="terminal-output"]');
    const rendered = marker => waitUntil(async () => (await output.textContent()).includes(marker), 'rendered terminal output');
    terminal.contrast = {};
    for (const colorScheme of ['dark','light']) {
      await page.emulateMedia({colorScheme});
      await page.locator('html[data-theme="' + colorScheme + '"]').waitFor();
      const colors = await input.evaluate(el => {
        const badges = [...el.closest('.rsi-terminal-pane').querySelectorAll('.rsi-terminal-badge:not([hidden])')];
        return [
          ...badges.map(badge => [getComputedStyle(badge).color, getComputedStyle(badge).backgroundColor]),
          [getComputedStyle(el,'::placeholder').color, getComputedStyle(el).backgroundColor],
        ];
      });
      assert.equal(colors.length,3);
      const ratios = colors.map(pair => colorContrast(...pair));
      assert(ratios.every(r => r >= 4.5),JSON.stringify({colors,ratios}));
      terminal.contrast[colorScheme] = ratios;
    }
    const windows = process.platform === 'win32';
    await input.fill(windows
      ? "$rsiFixture='isolated-'; Write-Output ($rsiFixture+'pty-ok')"
      : "rsiFixture=isolated-; echo ${rsiFixture}pty-ok");
    await submit.click();
    await rendered('isolated-pty-ok');

    await page.screenshot({ path: join(directory, 'terminal.png') });

    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-session-id="${sessionId}"]`).click();
    await chooseConversationAction(page, 'button[data-dock-tab="terminal"]');
    assert.equal(await tab.getAttribute('data-terminal-tab'), identity);
    await rendered('isolated-pty-ok');
    assert.equal(await input.isEditable(), false);
    assert.equal(await submit.isDisabled(), true);
    await page.screenshot({ path: join(directory, 'terminal-restore.png') });
    const rows = output.locator('.rsi-term-row');
    terminal.hostRows = await rows.count();
    await page.setViewportSize({width: 1440, height: 660});
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    terminal.followerRows = await rows.count();
    assert.equal(terminal.followerRows, terminal.hostRows);
    await page.locator('[data-action="takeover-terminal"]').click();
    await waitUntil(async () => await rows.count() < terminal.hostRows, 'writable terminal fits the smaller viewport');
    terminal.controllerRows = await rows.count();
    await input.fill(windows ? "Write-Output ($rsiFixture+'restored')" : "echo ${rsiFixture}restored");
    await submit.click();
    await rendered('isolated-restored');
    terminal.restoredReadOnly = true;
    terminal.takeover = true;

    await page.locator('button[data-action="close-terminal"]').click();
    await page.locator('button[data-action="open-terminal"]').waitFor({ state: 'visible' });

    assert.equal(service.provider.requests.length, setupRequests, 'terminal operation must not invoke the model');
    assert.deepEqual(await page.evaluate(() => window.terminalStyleViolations), [], 'terminal blocked by product CSP');
    await disconnectBrowser(page);
    assert.deepEqual(errors, []);
    assert.equal(terminal.subscriptions, 2);
    assert(terminal.binaryBytes > 0);
    await writeFile(
      join(directory, 'result.json'),
      JSON.stringify({ status: 'passed', browser: browser.version(), terminal_model_requests: 0, terminal }, null, 2),
    );
  } catch (error) {
    await recordTaskFailure(page, directory, { error: String(error), errors, terminal });
    throw error;
  } finally {
    await context?.close().catch(() => {});
    await browser.close();
    await service?.close();
  }
}
await closePaired();
