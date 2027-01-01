import assert from 'node:assert/strict';
import {waitUntil} from './service.mjs';
import { writeFile } from 'node:fs/promises';
import { join, relative } from 'node:path';
import { createHash, randomBytes } from 'node:crypto';
import { browserNames } from './task-checks.mjs';
import { wireDescriptor } from '../../../apps/devtools/wire-descriptors.mjs';

export const protocols = Object.freeze({
  api: wireDescriptor(new URL('../../../crates/rsi-api/protocol/wire-contract.json', import.meta.url)),
  device: wireDescriptor(new URL('../../../crates/rsi-api/device-api/wire-contract.json', import.meta.url)),
  session: wireDescriptor(new URL('../../../crates/rsi/session-api/wire-contract.json', import.meta.url)),
  workspace: wireDescriptor(new URL('../../../crates/rsi-workspace/api/wire-contract.json', import.meta.url)),
  workspaceDefault: wireDescriptor(new URL('../../../crates/rsi/workspace-default-api/wire-contract.json', import.meta.url)),
  files: wireDescriptor(new URL('../../../crates/rsi/session-files/wire-contract.json', import.meta.url)),
  configuration: wireDescriptor(new URL('../../../crates/rsi/configuration-api/wire-contract.json', import.meta.url)),
  pluginHost: wireDescriptor(new URL('../../../crates/rsi/plugin-host-api/wire-contract.json', import.meta.url)),
  picker: wireDescriptor(new URL('../../../crates/rsi/directory-picker-api/wire-contract.json', import.meta.url)),
  automation: wireDescriptor(new URL('../../../crates/rsi/deploy-check-api/wire-contract.json', import.meta.url)),
  acp: wireDescriptor(new URL('../../../crates/rsi-acp/api/wire-contract.json', import.meta.url)),
  ui: wireDescriptor(new URL('../../../crates/rsi/ui-api/wire-contract.json', import.meta.url)),
  schedule: wireDescriptor(new URL('../../../crates/rsi/schedule/wire-contract.json', import.meta.url)),
  history: wireDescriptor(new URL('../../../crates/rsi/history-api/wire-contract.json', import.meta.url)),
  navigation: wireDescriptor(new URL('../../../crates/rsi/navigation-api/wire-contract.json', import.meta.url)),
  review: wireDescriptor(new URL('../../../crates/rsi/workspace-review-api/wire-contract.json', import.meta.url)),
  settings: wireDescriptor(new URL('../../../crates/rsi-settings/api/wire-contract.json', import.meta.url)),
});

const hostEpochs = new WeakMap();

export async function openComposerFileChooser(page) {
  await page.locator('[data-action=composer-actions]').click();
  const [chooser] = await Promise.all([
    page.waitForEvent('filechooser'),
    page.getByRole('option', {name:/\/file$/}).click(),
  ]);
  return chooser;
}

async function ensureInspectorStart(page, inspector) {
  if (!(await inspector.isVisible())) {
    await page.locator('[data-action="open-inspector"]').click();
    await inspector.waitFor({ state: 'visible' });
  }
  const start = inspector.locator('.rsi-inspector-start');
  if (!(await start.isVisible())) {
    const guideChip = inspector.locator('[data-dock-strip-tab="guide"]');
    if ((await guideChip.count()) > 0) await guideChip.locator('.rsi-dock-tab-title').click();
    else await inspector.locator('[data-dock-action="add-tab"]').click();
    await start.waitFor({ state: 'visible' });
  }
  return start;
}

export async function chooseConversationAction(page, selector) {
  const dockMatch = /data-dock-tab=["']?([^"'\]]+)/.exec(selector);
  if (dockMatch) {
    const tabId = dockMatch[1];
    const inspector = page.locator('#rsi-inspector');
    const wasHidden = !(await inspector.isVisible());
    if (wasHidden) {
      await page.locator('[data-action="open-inspector"]').click();
      await inspector.waitFor({ state: 'visible' });
    }
    if (await inspector.locator('.rsi-rightbar').isVisible()) {
      await page.evaluate(id => {
        const dock = window.__E2E__?.app?.dock;
        if (dock) {
          dock.selectRightTab(
            id.startsWith('plugin:')
              ? { kind: 'plugin', key: id.slice('plugin:'.length) }
              : { kind: 'builtin', tab: id },
          );
        }
      }, tabId);
      return;
    }
    const existing = inspector.locator(`[data-dock-strip-tab="${tabId}"]`);
    if ((await existing.count()) > 0) {
      if ((await existing.getAttribute('aria-selected')) !== 'true') {
        await existing.locator('.rsi-dock-tab-title').click();
        return;
      }
      if (!wasHidden) return;
    }
    const start = await ensureInspectorStart(page, inspector);
    if (tabId === 'guide') return;
    if (tabId === 'files' || tabId === 'terminal') {
      await start.locator(`[data-guide="${tabId}"]`).click();
      return;
    }
    const menuAction = tabId.startsWith('plugin:') ? tabId.slice('plugin:'.length) : tabId;
    await start.locator('[data-guide="more"]').click();
    await page.locator(`.rsi-context-menu:popover-open [data-menu-action="${menuAction}"]`).click();
    return;
  }
  const browserMatch = /data-action=["']?(new-browser-tab|toggle-web-browser)/.exec(selector);
  if (browserMatch) {
    const act = browserMatch[1];
    const inspector = page.locator('#rsi-inspector');
    const wasHidden = !(await inspector.isVisible());
    const start = await ensureInspectorStart(page, inspector);
    if (act === 'new-browser-tab') {
      await start.locator('[data-guide="browser"]').click();
      return;
    }
    await start.locator('[data-guide="more"]').click();
    await page.locator('.rsi-context-menu:popover-open [data-menu-action="toggle-web-browser"]').click();
    if (wasHidden && (await inspector.isVisible())) {
      await inspector.locator('[data-action="close-inspector"]').click();
      await inspector.waitFor({ state: 'hidden' });
    }
    return;
  }
  await page.locator('[data-action="conversation-actions"]').click();
  await page.locator('.rsi-topbar :popover-open').locator(selector).click();
}

export function colorContrast(foreground, background) {
  function luminance(color) {
    const [r,g,b] = color.match(/\d+/g).map(channel => {
      const c = Number(channel)/255;
      return c <= 0.04045 ? c/12.92 : ((c+0.055)/1.055)**2.4;
    });
    return 0.2126*r + 0.7152*g + 0.0722*b;
  }
  const fg = luminance(foreground);
  const bg = luminance(background);
  return (Math.max(fg,bg)+0.05)/(Math.min(fg,bg)+0.05);
}

export async function checkSettingsSwitch(control) {
  const page = control.page();
  await control.scrollIntoViewIfNeeded();
  await page.mouse.move(0,0);
  assert(await control.evaluate(node => node.checkVisibility({opacityProperty:true})), 'switch visible without hover');
  const colors = () => control.evaluate(node => ({
    forced: matchMedia('(forced-colors: active)').matches,
    track: getComputedStyle(node,'::before').backgroundColor,
    thumb: getComputedStyle(node,'::after').backgroundColor,
  }));
  const normal = await colors();
  assert(colorContrast(normal.track,normal.thumb) >= 3, 'switch thumb contrasts with its track');
  await page.emulateMedia({forcedColors:'active'});
  try {
    const {forced,track,thumb} = await colors();
    if (forced) assert(colorContrast(track,thumb) >= 3, 'switch thumb contrasts with the forced-color track');
  } finally {
    await page.emulateMedia({forcedColors:'none'});
  }
}

function waitForTheme(page, scheme) {
  return page.locator('html[data-theme="' + scheme + '"]').waitFor();
}

export async function emulateTheme(page, colorScheme) {
  await page.emulateMedia({colorScheme});
  await waitForTheme(page, colorScheme);
}

export async function checkPreviewThemes(page, report, settingsDocument) {
  const iframeCount = await page.locator('.rsi-file-viewer iframe:visible').count();
  const element = iframeCount
    ? await page.locator('.rsi-file-viewer iframe:visible').elementHandle()
    : await page.locator('.rsi-file-viewer .rsi-inline-preview:visible').elementHandle();
  const frame = iframeCount ? await element.contentFrame() : null;
  const text = frame
    ? await frame.locator('pre').elementHandle()
    : await page.locator('.rsi-file-viewer .rsi-inline-preview pre').elementHandle();
  const colors = {};
  async function check() {
    const background = await page.locator('body').evaluate(el => getComputedStyle(el).backgroundColor);
    if (frame) {
      await frame.waitForFunction(color => getComputedStyle(document.body).backgroundColor === color, background);
    } else {
      await page.waitForFunction(
        color => {
          const host = document.querySelector('.rsi-file-viewer .rsi-inline-preview:not([hidden])');
          return Boolean(host && getComputedStyle(host).backgroundColor === color);
        },
        background,
      );
    }
    assert(await text.evaluate(el => el.isConnected));
    return background;
  }
  for (const colorScheme of ['dark', 'light']) {
    await emulateTheme(page, colorScheme);
    colors[colorScheme] = await check();
    await page.screenshot({path:join(report, 'preview-' + colorScheme + '.png')});
  }
  assert.notEqual(colors.dark, colors.light);
  await page.emulateMedia({colorScheme:null});
  await openSidebarSettings(page);
  if (settingsDocument) {
    const action = page.getByRole('button', {name:/^(Open configuration file|打开配置文件)$/});
    await action.focus();
    assert(await action.isEnabled());
    assert(await action.evaluate(el => el === document.activeElement));
    await page.screenshot({path:join(report, 'settings-document.png')});
  }
  for (const choice of ['dark', 'light', 'system']) {
    await page.locator('#rsi-theme-' + choice).check();
    const scheme = choice === 'system' ? await page.evaluate(() =>
      matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light') : choice;
    await waitForTheme(page, scheme);
    assert.equal(await check(), colors[scheme]);
  }
  await page.keyboard.press('Escape');
  await text.dispose();
  await element.dispose();
  return colors;
}

export function launchBrowserOptions(extra = {}) {
  const executablePath = process.env.RSI_PLAYWRIGHT_EXECUTABLE_PATH;
  return {
    headless: true,
    ...(executablePath ? { executablePath } : {}),
    ...extra,
  };
}

export async function launchWorkbenchBrowser() {
  const [name] = browserNames(process.env.RSI_WEB_BROWSER);
  const playwright = await import('playwright');
  return playwright[name].launch(launchBrowserOptions());
}

export function writeBrowserResult(file, browser, result) {
  return writeFile(file, JSON.stringify({
    ...result, engine: browser.browserType().name(), browser: browser.version(),
  }));
}

export async function openBrowserPage(
  engine,
  errors = [],
  contextOptions = { ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } },
) {
  const browser = await engine.launch(launchBrowserOptions());
  try {
    const context = await browser.newContext(contextOptions);
    const page = await context.newPage();
    if (typeof page.setDefaultTimeout === 'function') {
      page.setDefaultTimeout(30_000);
    }
    if (typeof page.on === 'function' && Array.isArray(errors)) {
      page.on('pageerror', error => errors.push(error.message));
    }
    return { browser, context, page };
  } catch (creation) {
    try {
      await browser.close();
    } catch (cleanup) {
      throw new AggregateError([creation, cleanup], 'browser setup and cleanup failed');
    }
    throw creation;
  }
}

export async function openSidebarSettings(page) {
  const direct = page.locator('[data-action="open-settings"]');
  if (await page.locator('#rsi-navigation[inert]').count()) {
    await page.locator('main:visible [data-action="toggle-navigation"]').first().click();
  }
  await direct.click();
}

// CSS changes width before the workbench receives the resize event.
export async function resizeWorkbench(page, viewport) {
  await page.setViewportSize(viewport);
  await page.locator('.rsi-pane-left.is-drawer').waitFor({state:viewport.width < 768 ? 'attached' : 'detached'});
}

export async function waitForWorkbench(page) {
  const path = new URL(page.url()).pathname;
  if (path !== '/' && !path.startsWith('/document/')) {
    await page.waitForURL(url => url.pathname === '/' || url.pathname.startsWith('/document/'), {waitUntil: 'commit'});
  }
  await page.waitForFunction(() => {
    const p = location.pathname;
    const launcher = document.getElementById('launcher-shell');
    return (p === '/' || p.startsWith('/document/'))
      && location.hash === ''
      && (!launcher || launcher.hidden)
      && Boolean(document.querySelector('#root')?.childElementCount);
  });
}

export async function connectWithDeviceReceipt(page, origin, receipt) {
  hostEpochs.delete(page);
  await page.goto(origin, {waitUntil: 'commit'});
  await page.locator('#receipt').fill(typeof receipt === 'string' ? receipt : JSON.stringify(receipt));
  await page.locator('#connect-button').click({noWaitAfter: true});
  await waitForWorkbench(page);
  const jsCookie = await page.evaluate(() => document.cookie);
  assert(!jsCookie.includes('rsi_session'), 'HttpOnly session cookie must not be visible to document.cookie');
}

export async function connectWithLocalLaunch(page, launchUrl) {
  hostEpochs.delete(page);
  await page.goto(launchUrl, {waitUntil: 'commit'});
  await waitForWorkbench(page);
}

export async function disconnectBrowser(page) {
  const { deviceId } = await readCallerIdentity(page);
  hostEpochs.delete(page);
  const status = await page.evaluate(async expectedDevice => {
    const headers = { 'x-rsi-csrf': '1' };
    if (expectedDevice) headers['x-rsi-expected-device'] = expectedDevice;
    const response = await fetch('/api/v2/logout', {
      method: 'POST',
      credentials: 'same-origin',
      headers,
    });
    return response.status;
  }, deviceId);
  assert(status === 200 || status === 204, `unexpected logout status ${status}`);
}

export async function verifySignOut(page, retryScreenshot) {
  const path = '**/api/v2/logout';
  const logout = page.locator('[data-action="logout"]');
  const draft = page.locator('[data-composer-input]');
  const originalUrl = page.url();
  await draft.fill('Keep this unsent draft after a failed sign-out.');
  const confirm = page.locator('[data-action="confirm-logout"]');
  const cancel = page.locator('dialog[open] button[value="cancel"]');
  const openConfirmation = async () => {
    await page.locator('[data-action=footer-menu]').click();
    await logout.click();
    await confirm.waitFor();
    assert(await page.locator('.rsi-sidebar-footer [role="alert"]').isHidden(), 'previous sign-out failure cleared');
    assert(await cancel.evaluate(el => el === document.activeElement));
  };
  const attempted = [];
  const record = request => {
    if (new URL(request.url()).pathname === '/api/v2/logout') attempted.push(request.method());
  };
  page.on('request', record);
  for (const dismiss of [() => page.keyboard.press('Escape'), () => cancel.click()]) {
    await openConfirmation();
    await dismiss();
    await confirm.waitFor({state:'detached'});
    assert(await page.locator('[data-action=footer-menu]').evaluate(el => el === document.activeElement));
    assert.equal(await draft.evaluate(field => field.value), 'Keep this unsent draft after a failed sign-out.');
  }
  page.off('request', record);
  assert.deepEqual(attempted, []);
  for (const failure of [route => route.fulfill({status:503}), route => route.abort()]) {
    await page.route(path, failure);
    try {
      await openConfirmation();
      await confirm.click();
      await page.locator('.rsi-sidebar-footer [role="alert"]').waitFor({timeout:5000});
      assert.equal(page.url(), originalUrl);
      assert.equal(await draft.evaluate(field => field.value), 'Keep this unsent draft after a failed sign-out.');
      assert(await logout.isEnabled());
    } finally {
      await page.unroute(path, failure);
    }
  }
  await page.screenshot({path:retryScreenshot});
  const completed = page.waitForResponse(response => new URL(response.url()).pathname === '/api/v2/logout');
  await openConfirmation();
  await confirm.click();
  assert((await completed).ok());
  await page.waitForURL(url => url.pathname === '/');
  await page.locator('#login-panel').waitFor({ state: 'visible' });
  const response = await page.request.head(new URL('/document/', originalUrl).href, {maxRedirects:0});
  assert(!response.ok(), 'a signed-out browser must lose access to the workbench');
}

async function rawFetchJson(page, path, payload, extraHeaders = {}) {
  const {status, rawText} = await page.evaluate(
    async ({ targetPath, body, headers }) => {
      const response = await fetch(targetPath, {
        method: 'POST',
        credentials: 'same-origin',
        headers: {
          'content-type': 'application/json',
          'x-rsi-wire-version': '2',
          'x-rsi-csrf': '1',
          ...headers,
        },
        body,
      });
      return {status:response.status, rawText:await response.text()};
    },
    { targetPath: path, body: JSON.stringify(payload), headers: extraHeaders },
  );
  let body = null;
  if (rawText) {
    try { body = JSON.parse(rawText); }
    catch { body = rawText; }
  }
  return {status, rawText, body};
}

export async function ensureHostEpoch(page) {
  const cached = hostEpochs.get(page);
  if (cached) return cached;
  const desc = await rawFetchJson(
    page,
    `/api/v2/${protocols.api.name}/${protocols.api.version}/connection/describe/1/read`,
    { wire_version: 2 },
  );
  assert.equal(desc.status, 200, 'connection/describe failed');
  assert.equal(desc.body?.wire_version, 2);
  const epoch = desc.body.host_epoch;
  assert.match(epoch, /^[0-9a-f]{32}$/);
  hostEpochs.set(page, epoch);
  return epoch;
}

export async function readHostSettings(page, namespace) {
  const {status,body} = await rsiApi(page,protocols.settings,'settings','read',1,'read',{namespace});
  assert.equal(status,200);
  return body.value;
}

export async function switchAutoReview(page, enabled) {
  await page.locator('[data-action=open-plugins]').click();
  await page.locator('[data-settings-page=auto-review]').click();
  const input = page.locator('[data-plugin-settings=auto-review] input[name=enabled]:enabled');
  assert.equal(await input.isChecked(),!enabled);
  await input.click();
  await waitUntil(async ()=>(await readHostSettings(page, 'rsi.auto-review')).enabled === enabled,'Auto switch');
}

export async function rsiApi(page, protocol, domain, operation, version, effect, payload, extraHeaders = {}) {
  const headers = { ...extraHeaders };
  if (!(domain === 'connection' && operation === 'describe') && !headers['x-rsi-host-epoch']) {
    headers['x-rsi-host-epoch'] = await ensureHostEpoch(page);
  }
  const path = `/api/v2/${protocol.name}/${protocol.version}/${domain}/${operation}/${version}/${effect}`;
  let response = await rawFetchJson(page, path, payload, headers);
  if (response.status === 409 && response.body?.code === 'epoch_stale' && !extraHeaders['x-rsi-host-epoch']) {
    hostEpochs.delete(page);
    headers['x-rsi-host-epoch'] = await ensureHostEpoch(page);
    response = await rawFetchJson(page, path, payload, headers);
  }
  return response;
}

export async function readCallerIdentity(page) {
  const {status, body} = await rsiApi(page, protocols.api, 'connection', 'caller', 1, 'read', {});
  assert.equal(status, 200, 'connection/caller failed');
  assert.equal(body?.kind, 'device');
  assert.match(body.device_id, /^[0-9a-f]{32}$/);
  return {host_epoch:hostEpochs.get(page), deviceId:body.device_id};
}

export async function rsiStream(page, protocol, domain, operation, version, payload, maxItems = 512) {
  const { deviceId, host_epoch } = await readCallerIdentity(page);
  const path = `/api/v2/${protocol.name}/${protocol.version}/${domain}/${operation}/${version}/stream`;
  return page.evaluate(
    async ({ streamPath, streamPayload, subprotocol, limit }) => {
      const wsProto = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const url = `${wsProto}//${location.host}/api/v2/mux`;

      return new Promise((resolve, reject) => {
        const ws = new WebSocket(url, [subprotocol]);
        ws.binaryType = 'arraybuffer';
        const items = [];
        const textChunks = new Map();
        const pendingBin = new Map();
        let delivered = 0;
        let settled = false;

        function finish(kind, muxId, jsonText) {
          if (kind === 0x84) return;
          if (kind === 0x85) {
            items.push(JSON.parse(jsonText));
            delivered += 1;
            if (delivered >= 32) {
              const credits = delivered;
              delivered = 0;
              ws.send(`06:${muxId}\n{"credits":${credits}}`);
            }
            if (items.length >= limit) {
              settled = true;
              ws.close(1000, 'limit');
              resolve(items);
            }
          } else if (kind === 0x88) {
            settled = true;
            ws.close(1000, 'done');
            resolve(items);
          } else if (kind === 0x82 || kind === 0x83 || kind === 0x86 || kind === 0x87) {
            settled = true;
            ws.close(1000, 'error');
            reject(new Error(`mux stream error (0x${kind.toString(16)}): ${jsonText}`));
          }
        }

        ws.onopen = () => {
          ws.send(`01:1:${streamPath}\n${JSON.stringify(streamPayload)}`);
        };
        ws.onerror = () => {
          if (!settled) {
            settled = true;
            reject(new Error(`mux WebSocket error on ${streamPath}`));
          }
        };
        ws.onclose = event => {
          if (!settled) {
            settled = true;
            reject(new Error(`mux WebSocket closed prematurely (${event.code}) on ${streamPath}`));
          }
        };
        ws.onmessage = event => {
          if (settled) return;
          if (typeof event.data === 'string') {
            const nl = event.data.indexOf('\n');
            if (nl < 4) return;
            const head = event.data.slice(0, nl);
            const body = event.data.slice(nl + 1);
            const kind = Number.parseInt(head.slice(0, 2), 16);
            const rest = head.slice(3);
            if (kind === 0x90) {
              const [origHex, idStr, binStr] = rest.split(':');
              textChunks.set(Number(idStr), {
                kind: Number.parseInt(origHex, 16),
                binLen: Number(binStr),
                chunks: [body],
              });
              return;
            }
            if (kind === 0x91) {
              textChunks.get(Number(rest))?.chunks.push(body);
              return;
            }
            if (kind === 0x92) {
              const id = Number(rest);
              const entry = textChunks.get(id);
              if (!entry) return;
              textChunks.delete(id);
              entry.chunks.push(body);
              const fullJson = entry.chunks.join('');
              if (entry.binLen > 0) pendingBin.set(id, { kind: entry.kind, jsonText: fullJson, remaining: entry.binLen });
              else finish(entry.kind, id, fullJson);
              return;
            }
            const colon = rest.indexOf(':');
            const muxId = Number(colon === -1 ? rest : rest.slice(0, colon));
            const binLen = colon === -1 ? 0 : Number(rest.slice(colon + 1));
            if (binLen > 0) pendingBin.set(muxId, { kind, jsonText: body, remaining: binLen });
            else finish(kind, muxId, body);
          } else if (event.data instanceof ArrayBuffer) {
            const bytes = new Uint8Array(event.data);
            if (bytes.byteLength >= 5 && bytes[0] === 0x8a) {
              const muxId = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(1, false);
              const entry = pendingBin.get(muxId);
              if (!entry) return;
              entry.remaining -= bytes.byteLength - 5;
              if (entry.remaining <= 0) {
                pendingBin.delete(muxId);
                finish(entry.kind, muxId, entry.jsonText);
              }
            }
          }
        };
      });
    },
    {
      streamPath: path,
      streamPayload: payload,
      subprotocol: `rsi-mux-v2.${deviceId}.${host_epoch}`,
      limit: maxItems,
    },
  );
}

export async function configureDeepSeek(page, model, limits) {
  await openSidebarSettings(page);
  await page.locator('[data-settings-tab="models"]').click();
  const advancedToggle = page.locator('section[aria-label="Advanced settings"] button.rsi-models-fold-toggle');
  if ((await advancedToggle.getAttribute('aria-expanded')) === 'false') {
    await advancedToggle.click();
  }
  await page.locator('#rsi-prov-family').selectOption('deepseek');
  await page.locator('#rsi-prov-deployment').fill('live-deepseek');
  await page.locator('#rsi-prov-endpoint').fill('https://api.deepseek.com');
  await page.locator('#rsi-prov-protocol').selectOption('chat-completions');
  const removeExtraRow = page.locator('[data-action="remove-model-row-1"]');
  if (await removeExtraRow.count()) await removeExtraRow.click();
  const toggleRow0 = page.locator('[data-action="toggle-model-row-0"]');
  if ((await toggleRow0.getAttribute('aria-expanded')) === 'false') {
    await toggleRow0.click();
  }
  await page.locator('#rsi-model-id-0').fill(model);
  await page.locator('#rsi-model-ctx-0').fill(String(limits.context_window_tokens));
  await page.locator('#rsi-model-out-0').fill(String(limits.max_output_reserve_tokens));
  await page.locator('[data-action="save-provider"]').click();
  await page.waitForFunction(model => {
    const select = document.querySelector('select[data-setting="default-model"]');
    return select?.value === `live-deepseek / ${model}` && !select.disabled;
  }, model);
  await page.locator('[data-action="close-settings"]').click();
}

export async function chooseDefaultPreset(page, id) {
  // A conflict replaces the radio. Locator.check() could retry on the new revision.
  const roster = page.locator('.rsi-preset-roster');
  await roster.locator(`input[value="${id}"]:enabled`).focus();
  await page.keyboard.press('Space');
  await page.locator('.rsi-preset-roster[aria-busy]').waitFor({state:'detached'});
}

export async function openWorkspaceSession(page, workspace, sessionId) {
  const group = page.locator(`[data-action="toggle-workspace"][data-workspace-id="${workspace.id}"]`);
  if (await group.getAttribute('aria-expanded') === 'false') await group.click();
  await page.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
}

export async function selectBlankWorkspace(page, id) {
  const button = page.locator('[data-action="select-blank-workspace"]');
  await button.click();
  await page.locator(`.rsi-workspace-menu button[value="${id}"]`).click();
  assert.equal(await button.getAttribute('value'), id);
}

export async function fixtureDefaultWorkspace(page, home) {
  const selector = '[data-action="select-blank-workspace"]';
  await page.waitForFunction(key => !!document.querySelector(key)?.value, selector);
  const result = await rsiApi(page, protocols.workspace, 'workspace', 'list', 7, 'read', {after:null, limit:2});
  assert.equal(result.status, 200);
  assert.equal(result.body.records.length, 1);
  const [record] = result.body.records;
  assert.equal(record.id, await page.locator(selector).getAttribute('value'));
  const expected = join(home, 'Documents', 'RSIversi', 'default-workspace');
  assert(!relative(expected, record.coordinates.path), 'Default workspace must reside in the fixture home');
  return record;
}

export function workspaceKey(workspace) {
  return createHash('sha256').update(workspace.coordinates.path, 'utf8').digest('hex');
}

export async function pickWorkspaceDirectory(picker, targetDir) {
  await picker.waitFor({state:'visible'});
  await picker.locator('.rsi-dir-edit-zone:not([disabled])').click();
  const pathInput = picker.locator('input[name="directory"]');
  await pathInput.fill(targetDir);
  await pathInput.press('Enter');
  await pathInput.waitFor({state:'detached'});
  await picker.locator('.rsi-dir-footer-action.rsi-btn-primary:not([disabled])').click();
  await picker.waitFor({state:'detached'});
}

export async function registerWorkspace(page, cwd) {
  const resp = await rsiApi(page, protocols.workspace, 'workspace', 'register', 7, 'mutation', {
    location: { kind: 'local' },
    path: cwd,
  });
  assert.equal(resp.status, 200, 'workspace register failed');
  return resp.body;
}

export async function attachSession(page, sessionId) {
  const resp = await rsiApi(page, protocols.session, 'session', 'attach', 9, 'read', {
    session_id: sessionId,
  });
  assert.equal(resp.status, 200, `session/attach failed: ${resp.rawText}`);
  return {
    target: sessionId,
    header: resp.body,
  };
}

export async function createWorkspaceSession(page, cwd, fork = null, preset = null) {
  const workspace = await registerWorkspace(page, cwd);
  const sessionId = `sess_${randomBytes(12).toString('hex')}`;
  const req = {
    workspace_id: workspace.id,
    session_id: sessionId,
    agent_preset_id: preset,
    ...(fork ? { fork } : {}),
  };
  const resp = await rsiApi(page, protocols.session, 'session', 'create', 12, 'mutation', req);
  assert.equal(resp.status, 200, `session/create failed: ${resp.rawText}`);
  const { target, header } = await attachSession(page, sessionId);
  return {
    sessionId,
    workspace,
    target,
    header,
    creation: resp.body?.creation,
    draft: resp.body?.draft,
  };
}

export async function submitSessionPrompt(page, sessionId, text, delivery = 'steer') {
  const resp = await rsiApi(page, protocols.session, 'session', 'submit', 8, 'mutation', {
    target:sessionId,
    input: {
      origin: 'user',
      delivery,
      message_id: `msg_${randomBytes(12).toString('hex')}`,
      content: [{ kind: 'text', text }],
      model: null,
      reasoning_effort: null,
      sandbox: null,
    },
  });
  assert.equal(resp.status, 200, `session/submit failed: ${resp.rawText}`);
  return resp.body;
}

export async function readSessionHistory(page, sessionId, limit = 128) {
  const resp = await rsiApi(page, protocols.session, 'session', 'history', 12, 'read', {
    target:sessionId,
    input: { before: null, limit },
  });
  assert.equal(resp.status, 200, `session/history failed: ${resp.rawText}`);
  assert.equal(resp.body.target, sessionId);
  return resp.body.body;
}

/** Reveal the unique tool of this name in the requested turn, including a program subcall. */
export async function revealTool(page, name, turnNumber) {
  const rows = turnNumber ? page.locator(`[data-turn-number="${turnNumber}"]`) : page;
  const tool = rows.locator(`.rsi-tool-result[data-tool-name="${name}"]`);
  const closed = rows.locator('.rsi-turn-fold-toggle[aria-expanded=false]:visible');
  await tool.or(closed).first().waitFor();
  for (const action of ['toggle-turn-fold', 'toggle-step-fold', 'toggle-subcalls']) {
    if (await tool.isVisible()) break;
    const fold = closed.and(page.locator(`[data-action="${action}"]`));
    if (await fold.isVisible()) await fold.click();
  }
  await tool.waitFor();
  return tool;
}

async function expandObject(parent, key) {
  const summary = parent.getByText('"' + key + '": {…}', {exact:true});
  await summary.click();
  const fields = summary.locator('..').locator(':scope > .rsi-json-fields');
  await fields.waitFor();
  return fields;
}

/** Follow the displayed tool into its recorded canonical value. */
export async function inspectToolValue(page, tool) {
  await tool.locator('..').locator('[data-action=inspect-tool]').press('Enter');
  const inspector = page.locator('.rsi-entry-tool .rsi-record-inspector');
  await inspector.locator(':scope > button').click();
  const result = inspector.locator('.rsi-record-detail > details');
  await result.locator(':scope > summary').click();
  return expandObject(result, 'value');
}

export async function inspectToolData(page, tool) {
  return expandObject(await inspectToolValue(page, tool), 'data');
}

export async function isSessionSettled(page, sessionId) {
  const history = await readSessionHistory(page, sessionId, 128);
  const facts = Array.isArray(history?.facts) ? history.facts : [];
  const claimed = new Set();
  const terminals = new Set();
  for (const fact of facts) {
    const type = fact?.type ?? fact?.body?.type;
    const turnId = fact?.turn_id ?? fact?.body?.turn_id;
    if (type === 'input_message_claimed' && turnId) claimed.add(turnId);
    if (type === 'turn_terminal' && turnId) terminals.add(turnId);
  }
  return claimed.size > 0 && [...claimed].every(turnId => terminals.has(turnId));
}

export async function cancelSession(page, sessionId, keepInbox = false) {
  return rsiApi(page, protocols.session, 'session', 'cancel', 5, 'mutation', {
    target:sessionId,
    input: {
      target: { kind: 'session', id: { keep_inbox: keepInbox } },
      reason: 'user',
    },
  });
}

export async function searchConversationHistory(page, workspace, sessionId, query) {
  const scope = {
    workspace: workspaceKey(workspace),
    conversation: { kind: 'native', id: sessionId },
  };
  for (let i = 0; i < 16; i += 1) {
    const adv = await rsiApi(page, protocols.history, 'history', 'advance', 2, 'mutation', {
      operation: 'advance',
      scope,
    });
    assert.equal(adv.status, 200, `history/advance failed: ${adv.rawText}`);
    if (!adv.body?.coverage?.has_more) break;
  }
  const search = await rsiApi(page, protocols.history, 'history', 'search', 2, 'read', {
    operation: 'search',
    scope,
    query,
    after: null,
  });
  assert.equal(search.status, 200, `history/search failed: ${search.rawText}`);
  return search.body;
}

export async function readWorkspaceReviewDiff(page, workspace, sessionId, relPath) {
  const scope = {
    workspace: workspaceKey(workspace),
    conversation: { kind: 'native', id: sessionId },
  };
  let latest = null;
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const listed = await rsiApi(page, protocols.review, 'workspace_review', 'latest', 1, 'read', {
      operation: 'latest',
      scope,
    });
    assert.equal(listed.status, 200, `workspace_review/latest failed: ${listed.rawText}`);
    const items = listed.body?.items ?? [];
    const candidate = items[0];
    if (candidate && candidate.phase !== 'pending') {
      latest = candidate;
      break;
    }
    await new Promise(resolve => setTimeout(resolve, 100));
  }
  assert(latest, 'expected settled workspace review interval');

  const files = await rsiApi(page, protocols.review, 'workspace_review', 'files', 1, 'read', {
    operation: 'files',
    scope,
    id: latest.id,
    offset: 0,
  });
  assert.equal(files.status, 200, `workspace_review/files failed: ${files.rawText}`);

  const diff = await rsiApi(page, protocols.review, 'workspace_review', 'diff', 1, 'read', {
    operation: 'diff',
    scope,
    id: latest.id,
    path: relPath,
    offset: 0,
  });
  assert.equal(diff.status, 200, `workspace_review/diff failed: ${diff.rawText}`);
  return {
    summary: latest,
    files: files.body,
    diff: diff.body,
  };
}
