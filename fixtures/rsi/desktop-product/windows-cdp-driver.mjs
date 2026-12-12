import { protocols, rsiApi } from '../web-product/workbench-browser.mjs';
import { chromium } from '../web-product/node_modules/playwright/index.mjs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

function parseArgs(argv) {
  const opts = {};
  for (let i = 2; i < argv.length; i += 2) {
    opts[argv[i].replace(/^--/, '')] = argv[i + 1];
  }
  return opts;
}

async function connectWithRetry(endpoint, timeoutMs = 45000) {
  const deadline = Date.now() + timeoutMs;
  let lastErr;
  while (Date.now() < deadline) {
    try {
      return await chromium.connectOverCDP(endpoint, { timeout: 5000 });
    } catch (err) {
      lastErr = err;
      await new Promise((r) => setTimeout(r, 250));
    }
  }
  throw new Error(`WebView2 CDP connect timeout at ${endpoint}: ${lastErr}`);
}

async function findWorkbenchPage(browser, timeoutMs = 45000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    for (const ctx of browser.contexts()) {
      for (const page of ctx.pages()) {
        try {
          const ready = await page.evaluate(() => {
            const p = location.pathname;
            const root = document.querySelector('#root');
            return (p === '/' || p.startsWith('/document/')) && location.hash === '' && Boolean(root?.children.length) && Boolean(document.querySelector('textarea[name="prompt"]'));
          });
          if (ready) return page;
        } catch {
          // Page still navigating from launcher to workbench.
        }
      }
    }
    await new Promise((r) => setTimeout(r, 150));
  }
  throw new Error('Timed out waiting for WebView2 workbench mount');
}

const rawOpts = parseArgs(process.argv);
const opts = rawOpts.spec ? JSON.parse(await readFile(rawOpts.spec, 'utf8')) : rawOpts;
const mode = opts.mode || 'first';
const cdpUrl = opts.cdp;
const reportDir = opts.report;
const workspace = opts.workspace;
const pickedDir = opts.pickedDir || '';
const promptText = opts.prompt || 'Desktop Windows conversation verified.';
const expectedReply = opts.expected || 'Desktop conversation verified.';
const sessionIdArg = opts.session || '';
const expectedOrigin = opts.origin || '';
const isLive = opts.live === true || opts.live === '1';

async function checkActionCard(page, reopened) {
  const action = reopened ? 'open-page' : 'create-page';
  await page.locator('[data-action="' + action + '"]').click();
  const view = page.locator('.rsi-card-page[data-placement="sidebar-right"]');
  await view.getByText('Check the seedlings.').waitFor();
  if (!await view.evaluate(el => el.contains(document.activeElement))) throw Error('Page did not receive focus');
  await page.screenshot({path:join(reportDir,reopened ? 'card-reopened.png' : 'card-created.png')});
  await page.keyboard.press('Escape');
  await page.locator('[data-action="open-page"]:focus').waitFor();
  if (reopened) {
    await page.locator('[data-action="undo-card"]').click();
    await page.locator('[data-action="create-page"]').waitFor();
    await page.screenshot({path:join(reportDir,'card-undone.png')});
  }
}
const runSandboxSlice = opts.sandboxSlice === true || opts.sandboxSlice === '1';
const protocol = JSON.parse(await readFile(opts.protocol, 'utf8'));

async function measureMemory(page) {
  const workspace = page.locator('[data-action="select-blank-workspace"] option:checked');
  await page.locator('textarea[name="prompt"]').waitFor();
  await page.waitForFunction(() => !!document.querySelector('[data-action="select-blank-workspace"]')?.value);
  let label = (await workspace.textContent()).trim();
  const corpus = opts.activeCase;
  const stop = page.locator('[data-action="stop-turn"]');
  if (corpus) {
    // Keep the one test workspace used by the paired reference. Its files live
    // under the fixture report, independent of the Windows account's Documents.
    const initialWorkspace = await workspace.getAttribute('value');
    await page.locator('[data-action="add-workspace"]').click();
    await page.locator('.rsi-workspace-picker input[name="directory"]').fill(opts.workspace);
    await page.locator('.rsi-workspace-picker button[type="submit"]').click();
    await page.locator('.rsi-workspace-picker').waitFor({state:'detached'});
    const added = page.locator('[data-action="select-workspace"]').filter({hasText:/^workspace$/});
    await added.waitFor();
    const registered = await added.getAttribute('data-workspace-id');
    if (!initialWorkspace || !registered || initialWorkspace === registered) throw Error('Expected a separate fixture workspace');
    const removed = await rsiApi(page, protocols.workspace, 'workspace', 'delete', 6, 'mutation', {id:initialWorkspace});
    if (removed.status !== 200 || removed.body !== true) throw Error('Unable to retire initial fixture registration');
    await page.reload();
    await page.locator('[data-action="select-workspace"][data-workspace-id="'+registered+'"]').click();
    label = opts.workspace.split(/[\\/]/).at(-1);
    const send = async text => {
      await page.locator('textarea[name="prompt"]').fill(text);
      await page.locator('[data-action="send-prompt"]').click();
    };
    await send(corpus.seed);
    await page.getByText(corpus.answer,{exact:true}).last().waitFor();
    await stop.waitFor({state:'hidden'});
    await send(corpus.prompt);
    await page.getByText(corpus.waiting,{exact:true}).last().waitFor();
    await stop.waitFor();
    await page.locator('[data-action="conversation-actions"]').click();
    await page.locator('.rsi-topbar :popover-open [data-dock-tab="files"]').click();
    await page.getByRole('button',{name:corpus.file,exact:true}).click();
    const text = await page.locator('.rsi-file-preview').frameLocator('iframe').locator('pre').textContent();
    if (text !== corpus.contents) throw Error('Opened preview differs from corpus');
  }
  const sampler = fileURLToPath(new URL('../process_memory.py', import.meta.url));
  const samples = JSON.parse(execFileSync(opts.python,
    [sampler, String(opts.browserPid), '--hosts', String(opts.hostPid)], {encoding:'utf8', windowsHide:true}));
  await page.screenshot({path:join(reportDir, mode+'-desktop.png')});
  const view = await page.evaluate(() => ({width:innerWidth,height:innerHeight,density:devicePixelRatio,
    locale:document.documentElement.lang,theme:document.documentElement.dataset.theme}));
  if (corpus) {
    if (!await stop.isVisible()) throw Error('Reply ended during sampling');
    if (await page.locator('.rsi-session-item[data-session-id]').count() !== 1) throw Error('Expected one conversation');
    const released = await fetch(opts.releaseUrl, {method:'POST'});
    if (!released.ok) throw Error('Fixture provider failed to release the reply');
    await page.getByText(corpus.released,{exact:false}).last().waitFor();
    await stop.waitFor({state:'hidden'});
  }
  return {renderer:'WebView2', workspace:label, view, memory_samples:samples,
    ...(corpus && {active_workspace:corpus})};
}

async function unauthorizedHello(protocol) {
  if (typeof window.__TAURI_INTERNALS__?.invoke !== 'function') return 'unavailable';
  const call = window.__TAURI_INTERNALS__.invoke('rsi_bridge', {
    token: '0'.repeat(64), payload: JSON.stringify({ protocol, operation: { kind: 'hello' } }),
  });
  return Promise.race([
    call.then(() => 'accepted', (error) => String(error).includes('restricted to the current main document')
      ? 'restricted' : 'rejected'),
    new Promise((resolve) => setTimeout(() => resolve('unanswered'), 1500)),
  ]);
}

async function checkChildFrame(page, src) {
  const iframe = await page.evaluateHandle((src) => {
    const frame = document.createElement('iframe');
    frame.setAttribute('sandbox', 'allow-scripts');
    frame.hidden = true;
    frame.src = src;
    document.body.appendChild(frame);
    return frame;
  }, src);
  try {
    const frame = await iframe.contentFrame();
    await frame.waitForURL(new URL(src, page.url()).href, { timeout: 10000 });
    const result = await frame.evaluate(() => {
      let parentBlocked = false;
      try { void parent.__RSI_DESKTOP_INVOKE__; } catch (error) { parentBlocked = error.name === 'SecurityError'; }
      const directInvoke = typeof window.__RSI_DESKTOP_INVOKE__ !== 'undefined';
      const opaque = window.origin === 'null';
      const refused = opaque && parentBlocked && !directInvoke && !window.__TAURI__;
      return { src: location.pathname, opaque, parentBlocked, directInvoke, refused };
    });
    if (result.src !== src || !result.refused) throw new Error('Child iframe bridge refusal failed: ' + src);
    const rawHello = await frame.evaluate(unauthorizedHello, protocol);
    if (rawHello === 'accepted') throw new Error('Unauthorized child hello succeeded: ' + src);
    return { ...result, rawHello };
  } finally {
    await iframe.evaluate((frame) => frame.remove());
    await iframe.dispose();
  }
}

async function verifySession(page) {
  const hello = await page.evaluate(async (proto) => {
    try {
      const value = await window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'hello' } }));
      return { ok: true, value };
    } catch (error) {
      return { ok: false, error: String(error) };
    }
  }, protocol);
  if (!hello.ok) throw new Error(`Desktop bridge hello failed: ${JSON.stringify(hello)}`);

  const rawHello = await page.evaluate(unauthorizedHello, protocol);
  if (rawHello !== 'restricted') throw new Error('Expected native document capability refusal, got ' + rawHello);
  const iframeRefusal = await Promise.all(['/preview-local.html', '/plugin-sandbox.html'].map(
    (src) => checkChildFrame(page, src),
  ));

  const origin = await page.evaluate(() => location.origin);
  const retired = await page.evaluate(async () => {
    const out = [];
    for (const path of ['/_frame', '/_ack', '/_call/command']) {
      const res = await fetch(path, { method: 'POST' });
      out.push({ path, status: res.status });
    }
    return out;
  });
  if (!retired.every((item) => item.status === 401 || item.status === 404)) {
    throw new Error(`Retired routes returned unexpected status: ${JSON.stringify(retired)}`);
  }

  const waitForReply = async () => {
    const waitMs = isLive && mode === 'first' ? 360000 : 45000;
    await page.waitForFunction(
      (needle) => {
        const err = document.querySelector('.rsi-error-banner:not([hidden])');
        if (err) throw new Error(err.textContent || 'error banner visible');
        const stop = document.querySelector('[data-action="stop-turn"]');
        const rows = [...document.querySelectorAll('.rsi-entry-assistant')];
        return (!stop || stop.hidden) && rows.some((row) => (row.textContent || '').includes(needle));
      },
      expectedReply,
      { timeout: waitMs },
    );
  };
  let sessionId = sessionIdArg;
  let sandboxSlice = null;
  if (mode === 'first') {
    await page.locator('[data-action="add-workspace"]').click();
    await page.locator('.rsi-workspace-picker input[name="directory"]').fill(workspace);
    await page.locator('.rsi-workspace-picker button[type="submit"]').click();
    await page.locator('.rsi-workspace-picker').waitFor({ state: 'detached', timeout: 20000 });

    await page.locator('[data-action="new-session"]').click();
    await page.waitForFunction(() => Boolean(document.querySelector('.rsi-session-item.is-active')?.dataset.sessionId), { timeout: 20000 });
    sessionId = await page.evaluate(() => document.querySelector('.rsi-session-item.is-active')?.dataset.sessionId || '');

    await page.locator('textarea[name="prompt"]').fill(promptText);
    await page.locator('[data-action="send-prompt"]').click();
    await waitForReply();
    await page.screenshot({ path: join(reportDir, 'conversation.png') });
    if (opts.actionCards) await checkActionCard(page,false);
    if (runSandboxSlice) {
      await page.locator('[data-action="open-plugins"]').click();
      await page.locator('[data-plugin-tab="workspace"]').click();
      await page.locator('[data-action="approve-workspace-plugin-sandbox-probe"]').waitFor({ timeout: 20000 });
      await page.locator('[data-action="approve-workspace-plugin-sandbox-probe"]').click();
      try {
        await page.locator('[data-action="disable-workspace-plugin-sandbox-probe"]').waitFor({ timeout: 20000 });
      } catch (err) {
        const notice = await page.locator('.rsi-plugin-notice').textContent().catch(() => '');
        throw new Error(`Workspace plugin approve failed (notice=${JSON.stringify(notice)}): ${err.message}`);
      }
      await page.locator('[data-action="close-plugins"]').click();
      await page.locator('iframe.rsi-sandbox-frame[data-sandbox-ready="true"]').waitFor({ timeout: 20000 });
      await page.waitForFunction(
        () => (document.querySelector('textarea[name="prompt"]')?.value || '').startsWith('SANDBOX_PROBE:'),
        undefined,
        { timeout: 20000 },
      );
      const probeRaw = await page.evaluate(() =>
        (document.querySelector('textarea[name="prompt"]')?.value || '').slice('SANDBOX_PROBE:'.length),
      );
      const probeReport = JSON.parse(probeRaw);
      for (const field of ['topInvokeUndefined', 'tauriGlobalUndefined', 'parentBlocked', 'opaqueOrigin', 'tauriInvokeRefused']) {
        if (probeReport[field] !== true) {
          throw new Error(`Sandbox bridge refusal check failed (${field}): ${JSON.stringify(probeReport)}`);
        }
      }
      await page.locator('[data-action="conversation-actions"]').click();
      await page.locator('.rsi-topbar :popover-open [data-dock-tab="files"]').click();
      const previewBtn = page.locator('.rsi-file-preview button[value]').filter({ hasText: 'preview-slice.txt' });
      await previewBtn.waitFor({ timeout: 20000 });
      await previewBtn.click();
      const previewText = await page.locator('.rsi-file-preview').frameLocator('iframe').locator('pre').textContent({ timeout: 20000 });
      if (previewText !== 'Lazy preview slice verified.\n') {
        throw new Error(`Unexpected lazy preview content: ${JSON.stringify(previewText)}`);
      }
      const previewRefused = await page.evaluate(() => {
        const f = document.querySelector('.rsi-file-preview iframe');
        if (!f) return false;
        try { return !f.contentWindow.__RSI_DESKTOP_INVOKE__ && !f.contentWindow.__TAURI_INTERNALS__; } catch { return true; }
      });
      if (!previewRefused) throw new Error('Lazy preview iframe exposed native bridge');
      await writeFile(
        join(workspace, '.rsi', 'plugins', 'sandbox-probe', 'index.js'),
        'export async function render() { /* tampered */ }\n',
        'utf8',
      );
      await page.locator('[data-action="open-plugins"]').click();
      await page.locator('[data-plugin-tab="workspace"]').click();
      await page.locator('[data-action="rescan-workspace-plugins"]').click();
      await page.locator('[data-action="approve-workspace-plugin-sandbox-probe"]').waitFor({ timeout: 20000 });
      await page.locator('[data-action="close-plugins"]').click();
      await page.waitForFunction(
        () => document.querySelectorAll('iframe.rsi-sandbox-frame').length === 0,
        undefined,
        { timeout: 20000 },
      );
      const focusConnected = await page.evaluate(() => Boolean(document.activeElement && document.activeElement.isConnected));
      if (!focusConnected) throw new Error('Focus left disconnected after sandbox revocation');

      // Native Desktop bridge v10 top-frame proof (pick_directory cancel+select, read_clipboard_image, titlebar avoidance, file drop).
      const pickCancel = await page.evaluate(async (proto) => {
        try {
          const value = await window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'pick_directory' } }));
          return { ok: true, value };
        } catch (error) {
          return { ok: false, error: String(error) };
        }
      }, protocol);
      if (!pickCancel.ok || pickCancel.value?.path !== null) {
        throw new Error(`Expected pick_directory cancel to return {path:null}, got ${JSON.stringify(pickCancel)}`);
      }

      await page.locator('[data-action="add-workspace"]').click();
      await page.locator('[data-action="pick-native-directory"]').waitFor({ state: 'visible', timeout: 15000 });
      await page.locator('[data-action="pick-native-directory"]').click();
      await page.waitForFunction(
        (expected) => {
          const val = document.querySelector('.rsi-workspace-picker input[name="directory"]')?.value || '';
          return val.replace(/\\/g, '/').toLowerCase() === expected.replace(/\\/g, '/').toLowerCase();
        },
        pickedDir,
        { timeout: 25000 },
      );
      const pickedActual = await page.locator('.rsi-workspace-picker input[name="directory"]').inputValue();
      await page.keyboard.press('Escape');
      await page.locator('.rsi-workspace-picker').waitFor({ state: 'detached', timeout: 10000 });

      const clipImg = await page.evaluate(async (proto) => {
        try {
          const value = await window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'read_clipboard_image' } }));
          return { ok: true, value };
        } catch (error) {
          return { ok: false, error: String(error) };
        }
      }, protocol);
      if (!clipImg.ok || !clipImg.value || clipImg.value.media_type !== 'image/png' || clipImg.value.width !== 2 || clipImg.value.height !== 2) {
        throw new Error(`read_clipboard_image failed: ${JSON.stringify(clipImg)}`);
      }
      const pngBytes = Buffer.from(clipImg.value.base64, 'base64');
      if (pngBytes.subarray(0, 8).compare(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) !== 0) {
        throw new Error('read_clipboard_image did not return valid PNG magic bytes');
      }

      const dragAttr = await page.evaluate(() => document.querySelector('.rsi-topbar')?.getAttribute('data-rsi-drag-region'));
      if (dragAttr !== 'deep') throw new Error(`Expected .rsi-topbar[data-rsi-drag-region="deep"], got ${dragAttr}`);
      await page.locator('[data-action="conversation-actions"]').click();
      await page.locator('.rsi-topbar :popover-open').waitFor({ state: 'visible', timeout: 10000 });
      await page.keyboard.press('Escape');

      await page.evaluate((filePath) => {
        const input = document.querySelector('textarea[name="prompt"]');
        if (input) {
          input.value = '';
          input.dispatchEvent(new Event('input', { bubbles: true }));
        }
        window.dispatchEvent(new CustomEvent('rsi-native-file-drop', {
          detail: {
            phase: 'drop',
            position: { x: 120, y: 120 },
            entries: [{ path: filePath, name: 'preview-slice.txt', is_directory: false }],
          },
        }));
      }, join(workspace, 'preview-slice.txt'));
      const droppedMention = await page.locator('textarea[name="prompt"]').inputValue();
      if (!droppedMention.includes('@preview-slice.txt')) {
        throw new Error(`Expected @preview-slice.txt mention after native file drop, got ${JSON.stringify(droppedMention)}`);
      }

      sandboxSlice = {
        sandboxMountedAndPrefilled: true,
        bridgeRefusedInSandbox: true,
        probeReport,
        previewLazyMountedAndRefused: true,
        tamperRevokedApprovalAndUnmounted: true,
        focusConnectedAfterRevocation: focusConnected,
        nativeBridgeV10: {
          protocolVersion: protocol.version,
          pickDirectoryCancelled: true,
          pickDirectorySelected: pickedActual,
          readClipboardImagePngBytes: pngBytes.length,
          readClipboardImageSize: [clipImg.value.width, clipImg.value.height],
          titlebarDragRegionDeep: true,
          titlebarInteractiveAvoided: true,
          nativeFileDropMention: droppedMention.trim(),
        },
      };
    }
    if (opts.restart) {
      await page.keyboard.press('Control+Slash');
      await page.locator('[data-shortcut="search-history"]').click();
      await page.keyboard.press('Control+Alt+KeyY');
      await page.locator('[data-reset-shortcut="search-history"]').waitFor();
      await page.keyboard.press('Escape');
    }
  } else if (mode === 'reopen') {
    if (expectedOrigin && origin !== expectedOrigin) {
      throw new Error(`Origin changed across Desktop restart: ${origin} !== ${expectedOrigin}`);
    }
    await page.waitForFunction(() => document.querySelectorAll('.rsi-workspace-group, .rsi-session-item').length > 0, { timeout: 20000 });
    await page.evaluate(() => {
      for (const btn of document.querySelectorAll('.rsi-workspace-group button[aria-expanded="false"]')) {
        btn.click();
      }
    });
    try {
      await page.waitForFunction(
        (sid) => [...document.querySelectorAll('.rsi-session-item')].some((el) => el.dataset.sessionId === sid),
        sessionId,
        { timeout: 25000 },
      );
    } catch (err) {
      const diag = await page.evaluate(() => ({
        url: location.href,
        workspaces: [...document.querySelectorAll('.rsi-workspace-group')].map((el) => el.textContent?.slice(0, 80)),
        sessions: [...document.querySelectorAll('.rsi-session-item')].map((el) => ({ id: el.dataset.sessionId, text: el.textContent })),
        errors: [...document.querySelectorAll('.rsi-error-banner:not([hidden])')].map((el) => el.textContent),
      }));
      throw new Error(`Reopen session ${sessionId} not found: ${JSON.stringify(diag)} (${err.message})`);
    }
    await page.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
    await page.waitForFunction(
      (needle) => [...document.querySelectorAll('.rsi-entry-user .rsi-entry-body')].some((el) => (el.textContent || '').includes(needle)),
      promptText,
      { timeout: 25000 },
    );
    await waitForReply();
    await page.screenshot({ path: join(reportDir, 'restarted.png') });
    if (opts.actionCards) await checkActionCard(page,true);
    await page.keyboard.press('Control+Alt+KeyY');
    await page.waitForFunction(() => {
      const field = document.querySelector('.rsi-history-search [role="searchbox"]:focus');
      if (!field) return false;
      const { x, y, width, height } = field.getBoundingClientRect();
      return document.elementFromPoint(x + width / 2, y + height / 2) === field;
    }, undefined, { timeout: 10000 });
    await page.screenshot({ path: join(reportDir, 'restored-shortcut.png') });
    await page.keyboard.press('Escape');
  }

  const geometry = await page.evaluate(() => ({
    overflow: document.documentElement.scrollWidth - innerWidth,
    origin: location.origin,
    pathname: location.pathname,
  }));
  if (geometry.overflow > 1) {
    throw new Error(`Horizontal overflow detected: ${JSON.stringify(geometry)}`);
  }

  const negotiated = await page.evaluate(async () => {
    const res = await fetch('/api/v2/rsi-api-protocol/6/connection/describe/1/read', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-rsi-csrf': '1', 'x-rsi-wire-version': '2' },
      body: JSON.stringify({ wire_version: 2 }),
    });
    return { status: res.status, body: res.ok ? await res.json() : await res.text() };
  });

  const summary = {
    ok: true,
    mode,
    origin,
    sessionId,
    hello,
    rawHello,
    iframeRefusal,
    retired,
    geometry,
    negotiated,
    sandboxSlice,
    ...(mode === 'reopen' && { savedText: true, savedReply: true, searchShortcut: 'Mod+Alt+KeyY' }),
  };
  await writeFile(join(reportDir, `cdp-${mode}.json`), JSON.stringify(summary, null, 2));
  return summary;
}

const browser = await connectWithRetry(cdpUrl);
try {
  const page = await findWorkbenchPage(browser);
  const summary = ['idle', 'active'].includes(mode) ? await measureMemory(page) : await verifySession(page);
  await page.evaluate((proto) => {
    setTimeout(() => {
      window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'request_close' } }));
    }, 0);
  }, protocol);

  process.stdout.write(JSON.stringify(summary) + '\n');
} finally {
  await browser.close().catch(() => {});
}
