import { closePaired, paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { decodeMuxFrame, MuxFrameKind } from '../../../apps/web/src/kernel/mux-client.ts';
import { startService, waitUntil } from './service.mjs';
import {
  emulateTheme,
  chooseConversationAction,
  colorContrast,
  connectWithDeviceReceipt,
  disconnectBrowser,
  launchBrowserOptions,
  protocols,
  fixtureDefaultWorkspace,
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
  const terminal = {subscriptions:0, pages:0, binaryBytes:0, writes:0, inputBytes:0};
  let previewCalls;
  try {
    service = await startService({defaultWorkspace:true, binary, assets, report: directory });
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
          if (path.endsWith('/session/terminal-input/2/mutation')) {
            const data = Buffer.from(frame.binaryBytes);
            const header = 20 + data.readUInt16BE() + data[2] + data[3];
            assert(data.length > header && data.length <= header + 65536);
            assert.equal(data.subarray(20, 20 + data.readUInt16BE()).toString(), sessionId);
            terminal.writes++;
            terminal.inputBytes += data.length - header;
          }
        }
        if (previewCalls && /\/session\/(?:workspace-shells|workspace-conversation|create|terminal(?:-shells)?)\//.test(path)) {
          previewCalls.push(path.split('/session/')[1]);
        }
        if (path?.endsWith('/session/terminal-output/6/stream')) {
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
        if (!Buffer.isBuffer(payload) || payload.length < 5 || payload[0] !== MuxFrameKind.BinaryChunk) return;
        const muxId = payload.readUInt32BE(1);
        if (muxId !== outputId || !pendingItem) return;
        pendingItem.received += payload.length - 5;
        if (pendingItem.received === pendingItem.expected) {
          const done = pendingItem;
          pendingItem = undefined;
          recordItem(done.body, done.received);
        }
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
    const ws = await fixtureDefaultWorkspace(page, service.home);
    for (const [unregistered, status] of [["/tmp", 400], ["0".repeat(64), 422]]) {
      const denied = await rsiApi(page, protocols.session, 'session', 'workspace-shells', 1, 'read', unregistered);
      assert.equal(denied.status, status);
    }
    const input = page.locator('[data-composer-input]:visible').first();
    await input.fill('Keep this draft');
    previewCalls = [];
    await page.locator('[data-action="open-inspector"]').click();
    const picker = page.locator('.rsi-guide-shells');
    await picker.press('Enter');
    const choices = page.locator('[role=menu]:visible [data-menu-action^="shell-"]');
    await choices.first().waitFor();
    const preview = await choices.evaluateAll(items => items.map(button => ({
      id:button.dataset.menuAction.slice(6), label:button.textContent,
    })));
    await page.screenshot({path:join(directory, 'draft-shells.png')});
    await page.keyboard.press('Escape');
    assert(await picker.evaluate(button => button === document.activeElement));
    assert.deepEqual(previewCalls, ['workspace-shells/1/read']);
    terminal.preview = previewCalls;
    previewCalls = undefined;
    assert.equal(await input.evaluate(field => field.value), 'Keep this draft');
    await input.fill('');
    const sessionId = 'sess_terminal_fixture';
    const opened = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1,
      'mutation', {workspace_id: ws.id, fresh: sessionId, agent_preset_id: null});
    assert.equal(opened.status, 200);
    const catalog = await rsiApi(page, protocols.session, 'session', 'terminal-shells', 1,
      'read', {target:sessionId, input:null});
    assert.equal(catalog.status, 200);
    assert.deepEqual(preview, catalog.body.body.shells.map(({id,label}) => ({id,label})));
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('[data-action="new-session"]').click();
    await page.locator(`[data-session-id="${sessionId}"][aria-current="page"]`).waitFor();

    await chooseConversationAction(page, 'button[data-dock-tab="terminal"]');
    const closeTerminal = page.locator('button[data-action="close-terminal"]');
    const errorBanner = page.locator('.rsi-error-banner:visible');
    await closeTerminal.or(errorBanner).first().waitFor();
    if (await errorBanner.isVisible()) throw Error(await errorBanner.innerText());

    const tab = page.locator('[data-terminal-tab][aria-selected="true"]');
    const identity = await tab.getAttribute('data-terminal-tab');
    const status = page.locator('button.rsi-terminal-status');
    await status.click();
    const output = page.locator('[data-testid="terminal-output"]');
    const rendered = marker => waitUntil(async () => (await output.textContent()).includes(marker), 'rendered terminal output');
    terminal.contrast = {};
    for (const colorScheme of ['dark','light']) {
      await emulateTheme(page, colorScheme);
      const colors = await output.evaluate(el => {
        const badges = [...el.closest('.rsi-terminal-pane').querySelectorAll('.rsi-terminal-badge:not([hidden])')];
        return [
          ...badges.map(badge => [getComputedStyle(badge).color, getComputedStyle(badge).backgroundColor]),
          [getComputedStyle(el).color, getComputedStyle(document.body).backgroundColor],
        ];
      });
      assert.equal(colors.length,3);
      const ratios = colors.map(pair => colorContrast(...pair));
      assert(ratios.every(r => r >= 4.5),JSON.stringify({colors,ratios}));
      terminal.contrast[colorScheme] = ratios;
    }
    const windows = process.platform === 'win32';
    await page.keyboard.press('Escape');
    await output.focus();
    await output.pressSequentially(windows
      ? "$rsiFixture='isolated-'; Write-Output ($rsiFixture+'pty-ok')"
      : "rsiFixture=isolated-; echo ${rsiFixture}pty-ok");
    await output.press('Enter');
    await rendered('isolated-pty-ok');
    await output.click();
    terminal.preedit = await output.evaluate(screen => {
      const input = screen.querySelector('.rsi-term-ime');
      const cursor = screen.querySelector('.rsi-term-cursor').getBoundingClientRect();
      input.dispatchEvent(new CompositionEvent('compositionstart', {bubbles:true}));
      input.value = '你好';
      input.dispatchEvent(new InputEvent('input',{bubbles:true,isComposing:true,data:'你好'}));
      const rect = input.getBoundingClientRect();
      const opacity = getComputedStyle(input).opacity;
      input.dispatchEvent(new CompositionEvent('compositionend', {bubbles:true, data:''}));
      return {opacity, width:rect.width, dx:rect.x - cursor.x, dy:rect.y - cursor.y,
        canceled:input.value === '' && getComputedStyle(input).opacity === '0'};
    });
    const {opacity, width, dx, dy, canceled} = terminal.preedit;
    assert(opacity === '1' && width >= 24 && Math.abs(dx) < 2 && Math.abs(dy) < 4 && canceled,
      JSON.stringify(terminal.preedit));

    await page.screenshot({ path: join(directory, 'terminal.png') });

    await page.reload();
    await waitForWorkbench(page);
    // With no user facts the workspace's saved blank is reached through New Session.
    await page.locator('[data-action="new-session"]').click();
    await page.locator(`[data-session-id="${sessionId}"][aria-current="page"]`).waitFor();
    await chooseConversationAction(page, 'button[data-dock-tab="terminal"]');
    assert.equal(await tab.getAttribute('data-terminal-tab'), identity);
    await rendered('isolated-pty-ok');
    assert.equal(await output.getAttribute("data-read-only"), "true");
    await page.locator(".rsi-terminal-recovery .rsi-terminal-authority").waitFor();
    const previous = terminal.writes;
    await output.press('x');
    assert.equal(terminal.writes, previous);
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
    await output.evaluate((node, line) => {
      const paste = new ClipboardEvent("paste", {clipboardData:new DataTransfer(), bubbles:true, cancelable:true});
      // Gecko creates a fresh clipboard store for a synthetic event.
      paste.clipboardData.setData("text/plain", line);
      node.dispatchEvent(paste);
    }, windows ? "Write-Output ($rsiFixture+'restored')" : "echo ${rsiFixture}restored");
    await output.press('Enter');
    await rendered('isolated-restored');
    await output.pressSequentially(windows ? "Write-Output 'https://example.org/'" : "echo https://example.org/");
    await output.press('Enter');
    const url = output.locator('a[href="https://example.org/"]').last();
    await url.waitFor();
    assert.equal(await url.getAttribute("rel"), "noopener noreferrer");
    await output.press("Control+f");
    const field = page.locator(".rsi-terminal-search input");
    await field.fill("isolated-restored");
    assert.equal(await field.evaluate(() =>
      CSS.highlights.get("rsi-terminal-match")?.values().next().value?.toString()), "isolated-restored");
    await page.screenshot({path:join(directory,"terminal-find.png")});
    await field.press("Escape");
    assert(await output.locator(".rsi-term-ime").evaluate(field => field === document.activeElement));
    await page.keyboard.insertText(windows ? "Write-Output ($rsiFixture+'录入')" : "echo ${rsiFixture}录入");
    await page.keyboard.press("Enter");
    await rendered("isolated-录入");
    assert(terminal.writes > 2 && terminal.inputBytes > terminal.writes);
    terminal.search = terminal.url = true;
    terminal.restoredReadOnly = true;
    terminal.takeover = true;

    if (!windows) {
      await output.pressSequentially("printf '\\033]2;Build shell\\007'");
      await output.press('Enter');
      await tab.getByText("Build shell").waitFor();
    }
    await tab.dblclick();
    const rename = page.locator(".rsi-terminal-rename-input");
    const focused = element => element === document.activeElement;
    await rename.fill("First shell");
    assert.deepEqual(await rename.evaluate(input => {
      const event = new KeyboardEvent("keydown",{key:"Enter",keyCode:229,bubbles:true,cancelable:true});
      return [event.keyCode,input.dispatchEvent(event),document.activeElement === input];
    }), [229,true,true], "the input method owns Enter during composition");
    await rename.press("Enter");
    await tab.getByText("First shell").waitFor();
    assert(await tab.evaluate(focused));
    await page.locator('[data-dock-action="float"]').click();
    const floating = page.locator(".rsi-dock-host.is-floating");
    const title = floating.getByRole("button",{name:/Rename terminal.*First shell/});
    await title.press("Enter");
    await rename.fill("Discarded");
    await rename.press("Escape");
    assert(await title.evaluate(focused));
    await title.press("Space");
    assert.equal(await rename.inputValue(),"First shell");
    await rename.fill("Primary shell");
    await page.screenshot({path:join(directory,"terminal-floating-rename.png")});
    await rename.press("Enter");
    const renamed = floating.getByRole("button",{name:/Rename terminal.*Primary shell/});
    assert(await renamed.evaluate(focused));
    await floating.locator('[data-dock-action="dock"]').click();
    const caption = tab.getByText("Primary shell");
    await caption.waitFor();
    assert(await caption.evaluate(name => {
      const close = name.closest('[role=tab]').querySelector('[data-action=close-terminal]');
      return name.scrollWidth <= name.clientWidth &&
        name.getBoundingClientRect().right <= close.getBoundingClientRect().left + 0.5;
    }), "a short name fits beside the sandbox and close controls");
    assert.equal(await tab.getAttribute("data-terminal-tab"),identity);
    terminal.floatingRename = true;
    await page.locator('[data-dock-action=add-tab]').click();
    await page.locator('.rsi-guide-shells').click();
    await page.locator('[data-menu-action^="shell-"]').first().click();
    const first = page.locator('[data-terminal-tab="' + identity + '"]');
    await page.locator('[data-terminal-tab]').nth(1).waitFor();
    const second = await tab.getAttribute("data-terminal-tab");
    assert.notEqual(second,identity);
    await first.press("Shift+F10");
    await page.locator('[data-menu-action=split]').click();
    const firstOutput = page.locator('[data-terminal-pane="' + identity + '"] [data-testid=terminal-output]');
    const otherOutput = page.locator('[data-terminal-pane="' + second + '"] [data-testid=terminal-output]');
    await firstOutput.waitFor();
    await otherOutput.waitFor();
    const focus = await page.evaluate(() => {
      const updates = new MutationObserver(() => {});
      const labels = document.querySelectorAll(".rsi-terminal-status[aria-label]");
      for (const button of labels) {
        updates.observe(button, {attributeFilter:["aria-label"]});
      }
      const targets = [];
      for (const tab of document.querySelectorAll('[data-terminal-tab][aria-selected=true]')) {
        const panel = document.getElementById(tab.getAttribute("aria-controls"));
        const input = panel.querySelector(".rsi-term-ime");
        input.focus();
        if (document.activeElement === input && panel.getAttribute("role") === "tabpanel" &&
            panel.getAttribute("aria-labelledby") === tab.id) {
          targets.push(panel.dataset.terminalPane);
        }
      }
      const rewrites = updates.takeRecords().length;
      updates.disconnect();
      return {targets, labels: labels.length, rewrites};
    });
    terminal.splitFocus = {panels:focus.targets.length, labels:focus.labels, rewrites:focus.rewrites};
    assert.deepEqual(focus, {targets:[second, identity], labels:2, rewrites:0});
    await otherOutput.pressSequentially(windows ? "echo 'other-shell'" : "echo other-shell");
    await otherOutput.press("Enter");
    await waitUntil(async () => (await otherOutput.textContent()).includes("other-shell"), "second shell receives input");
    assert(!(await firstOutput.textContent()).includes("other-shell"));
    await firstOutput.pressSequentially(windows ? "echo ($rsiFixture+'first')" : "echo ${rsiFixture}first");
    await firstOutput.press("Enter");
    await waitUntil(async () => (await firstOutput.textContent()).includes("isolated-first"), "first shell receives split input");
    assert(!(await otherOutput.textContent()).includes("isolated-first"));
    const directlyClosable = () => first.locator("[data-action=close-terminal]").evaluate(button => {
      const rect = button.getBoundingClientRect();
      return button.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
    });
    assert(await directlyClosable(), "the selected split tab exposes its own close control");
    await page.screenshot({path:join(directory,"terminal-split.png")});
    terminal.independentSplit = true;
    const divider = page.locator(".rsi-dock-split-divider");
    await divider.press("End");
    await page.locator('.rsi-dock-split-divider[aria-valuenow="80"]').waitFor();
    assert(await directlyClosable(), "a narrow split keeps the selected tab's close control reachable");
    assert(await first.getByText("Primary shell").evaluate(name => name.offsetWidth >= 24 && name.offsetHeight > 0),
      "the narrow tab still shows its name");
    await first.hover();
    await first.locator("[data-action=close-terminal]").click();
    await first.waitFor({state:"detached"});
    await tab.hover();
    await closeTerminal.click();
    await closeTerminal.waitFor({state:"detached"});

    assert.equal(service.provider.requests.length, 0, 'terminal operation must not invoke the model');
    assert.deepEqual(await page.evaluate(() => window.terminalStyleViolations), [], 'terminal blocked by product CSP');
    await disconnectBrowser(page);
    assert.deepEqual(errors, []);
    assert.equal(terminal.subscriptions, 3);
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
