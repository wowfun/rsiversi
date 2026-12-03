import assert from 'node:assert/strict';
import http from 'node:http';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, extname, join, resolve } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { chromium } from 'playwright';
import { writeOwnedWorkbenchToDirectory } from '../../../apps/web/scripts/build-workbench.mjs';
import { launchBrowserOptions } from './workbench-browser.mjs';

const fixtureDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(fixtureDir, '../../..');
const webRoot = join(repoRoot, 'apps/web');

function mimeFor(pathname) {
  switch (extname(pathname)) {
    case '.html':
      return 'text/html; charset=utf-8';
    case '.js':
    case '.mjs':
      return 'text/javascript; charset=utf-8';
    case '.css':
      return 'text/css; charset=utf-8';
    case '.svg':
      return 'image/svg+xml';
    default:
      return 'application/octet-stream';
  }
}

function appCsp(origin) {
  const wsAuthority = origin.replace(/^http:\/\//, 'ws://');
  return [
    "default-src 'none'",
    "script-src 'self' 'wasm-unsafe-eval'",
    "style-src 'self'",
    `connect-src 'self' ${wsAuthority}`,
    "worker-src 'self'",
    "img-src 'self' blob: http: https:",
    "font-src 'self'",
    `frame-src ${origin}/preview-local.html ${origin}/preview-online.html ${origin}/plugin-sandbox.html ${origin}/downloads/`,
    "base-uri 'none'",
    "object-src 'none'",
    "frame-ancestors 'none'",
    "form-action 'none'",
  ].join('; ');
}

function sandboxLocalCsp(origin) {
  return [
    'sandbox allow-scripts',
    "default-src 'none'",
    "script-src 'unsafe-inline' blob:",
    "style-src 'unsafe-inline' blob:",
    'img-src data: blob:',
    'font-src blob: data:',
    "connect-src 'none'",
    "worker-src 'none'",
    "frame-src 'none'",
    "base-uri 'none'",
    "object-src 'none'",
    `frame-ancestors ${origin}`,
    "form-action 'none'",
  ].join('; ');
}

test('Real Browser opaque-origin /plugin-sandbox.html positive + negative isolation, navigation watchdog, async timeout, and cold-history non-resurrection', async () => {
  const buildDir = await mkdtemp(join(tmpdir(), 'rsi-sandbox-e2e-'));
  const probeHits = [];
  let serverOrigin = '';

  const sandboxHtmlBytes = await readFile(join(webRoot, 'plugin-sandbox.html'));
  const logoSvgBytes = await readFile(join(webRoot, 'public/logo.svg'));
  await writeOwnedWorkbenchToDirectory(buildDir);

  const testHarnessJs = Buffer.from(
    `import { SandboxFramePool, mountSandboxEsmSurface } from "/document/assets/kernel/plugin-sandbox-host.js";
import { renderHistoricalSurfaceEntry } from "/document/assets/plugins/session-surfaces-view.js";

window.__RSI_E2E__ = {
  pool: new SandboxFramePool(4),
  mountSandboxEsmSurface,
  renderHistoricalSurfaceEntry,
};
`,
    'utf8',
  );
  const harnessPageHtml = Buffer.from(
    `<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Sandbox Isolation Harness</title>
  <link rel="stylesheet" href="/document/assets/workbench.css">
  <script type="module" src="/e2e-harness.js"></script>
</head>
<body>
  <div id="root"></div>
</body>
</html>`,
    'utf8',
  );

  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url || '/', serverOrigin);
    if (url.pathname.startsWith('/probe/')) {
      probeHits.push(url.pathname);
      res.writeHead(200, { 'content-type': 'text/plain' });
      res.end('probe-hit');
      return;
    }
    if (url.pathname === '/harness') {
      res.writeHead(200, {
        'content-type': 'text/html; charset=utf-8',
        'content-security-policy': appCsp(serverOrigin),
        'referrer-policy': 'same-origin',
        'set-cookie': 'rsi_parent_marker=1; Path=/; SameSite=Lax',
      });
      res.end(harnessPageHtml);
      return;
    }
    if (url.pathname === '/e2e-harness.js') {
      res.writeHead(200, {
        'content-type': 'text/javascript; charset=utf-8',
        'content-security-policy': appCsp(serverOrigin),
      });
      res.end(testHarnessJs);
      return;
    }
    if (url.pathname === '/plugin-sandbox.html') {
      res.writeHead(200, {
        'content-type': 'text/html; charset=utf-8',
        'content-security-policy': sandboxLocalCsp(serverOrigin),
        'referrer-policy': 'no-referrer',
        'x-content-type-options': 'nosniff',
      });
      res.end(sandboxHtmlBytes);
      return;
    }
    if (url.pathname === '/logo.svg') {
      res.writeHead(200, { 'content-type': 'image/svg+xml' });
      res.end(logoSvgBytes);
      return;
    }
    if (url.pathname.startsWith('/document/')) {
      const rel = url.pathname.slice('/document/'.length) || 'index.html';
      try {
        const bytes = await readFile(join(buildDir, 'document', rel));
        res.writeHead(200, {
          'content-type': mimeFor(rel),
          'content-security-policy': appCsp(serverOrigin),
          'referrer-policy': 'same-origin',
        });
        res.end(bytes);
        return;
      } catch {
        res.writeHead(404).end();
        return;
      }
    }
    res.writeHead(404).end();
  });

  server.on('upgrade', (_req, socket) => {
    probeHits.push('/probe/ws-upgrade');
    socket.destroy();
  });

  await new Promise(resolveListen => server.listen(0, '127.0.0.1', resolveListen));
  const addr = server.address();
  serverOrigin = `http://127.0.0.1:${addr.port}`;

  const browser = await chromium.launch(launchBrowserOptions());
  try {
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const page = await context.newPage();
    await page.goto(`${serverOrigin}/harness`);
    await page.waitForFunction(() => Boolean(window.__RSI_E2E__));

    // Confirm parent document sees its non-HttpOnly test marker cookie, which the opaque frame MUST NOT see!
    const parentCookie = await page.evaluate(() => document.cookie);
    assert.match(parentCookie, /rsi_parent_marker=1/);

    // 1. Positive + Negative Isolation Probe inside real /plugin-sandbox.html!
    const isolationReport = await page.evaluate(async origin => {
      const { pool, mountSandboxEsmSurface } = window.__RSI_E2E__;
      const container = document.createElement('div');
      document.getElementById('root').replaceChildren(container);

      let capturedReport = null;
      let resolveDone;
      const donePromise = new Promise(r => {
        resolveDone = r;
      });

      const moduleJs = `
export async function render(root, api, props) {
  const results = {
    frameOrigin: window.origin,
    parentDocError: null,
    localStorageError: null,
    cookieResult: null,
    fetchError: null,
    wsClosedOrError: false,
    beaconSent: null,
    windowOpenReturnedNull: false,
    externalScriptBlocked: false,
    inlineDataImgLoaded: false,
  };

  try {
    void window.parent.document.title;
  } catch (e) {
    results.parentDocError = e.name;
  }

  try {
    void window.localStorage.length;
  } catch (e) {
    results.localStorageError = e.name;
  }

  try {
    results.cookieResult = { threw: false, value: document.cookie };
  } catch (e) {
    results.cookieResult = { threw: true, name: e.name };
  }

  try {
    await fetch(props.origin + "/probe/fetch");
    results.fetchError = "UNEXPECTED_SUCCESS";
  } catch (e) {
    results.fetchError = e.name;
  }

  results.wsClosedOrError = await new Promise(resolveWs => {
    try {
      const ws = new WebSocket(props.origin.replace(/^http:/, "ws:") + "/probe/ws");
      const done = ok => resolveWs(ok);
      ws.onerror = () => done(true);
      ws.onclose = () => done(true);
      ws.onopen = () => done(false);
      setTimeout(() => done(ws.readyState !== 1), 300);
    } catch {
      resolveWs(true);
    }
  });

  try {
    results.beaconSent = navigator.sendBeacon(props.origin + "/probe/beacon", "leak");
  } catch {
    results.beaconSent = false;
  }

  try {
    results.windowOpenReturnedNull = window.open(props.origin + "/probe/popup") === null;
  } catch {
    results.windowOpenReturnedNull = true;
  }

  results.externalScriptBlocked = await new Promise(resolveScript => {
    const s = document.createElement("script");
    s.src = props.origin + "/probe/script.js";
    s.onload = () => resolveScript(false);
    s.onerror = () => resolveScript(true);
    document.head.appendChild(s);
  });

  results.inlineDataImgLoaded = await new Promise(resolveImg => {
    const img = document.createElement("img");
    img.onload = () => resolveImg(true);
    img.onerror = () => resolveImg(false);
    img.src = "data:image/svg+xml;utf8," + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="blue"/></svg>');
    root.appendChild(img);
  });

  await api.prefillPrompt(JSON.stringify(results));
}
`;

      const mounted = mountSandboxEsmSurface({
        doc: document,
        container,
        pool,
        isDesktop: false,
        requireReadConfirmation: true,
        spec: {
          revision: 1,
          title: 'Isolation Probe',
          moduleJs,
          props: { origin },
          capabilities: ['prefill_prompt'],
          theme: 'dark',
        },
        callbacks: {
          isActionValid: () => true,
          prefillPrompt: text => {
            capturedReport = JSON.parse(text);
            resolveDone();
          },
          openDiff: async () => {},
          copyText: async () => {},
          readWorkspaceText: async p => ({ path: p, text: '', truncated: false }),
          onCloseRequest: () => {},
        },
        labels: {
          desktopDisabled: 'Disabled',
          capacityReached: 'Capacity',
          initTimeout: 'Surface did not initialize',
          navigationBlocked: 'Surface terminated: unexpected navigation blocked',
          retryMount: 'Retry Mount',
          closeSurface: 'Close',
          confirmReadPrompt: p => `Allow (${p})?`,
          allowRead: 'Allow Read',
          denyRead: 'Deny',
        },
      });

      await donePromise;
      mounted.dispose();
      return capturedReport;
    }, serverOrigin);

    assert.equal(isolationReport.frameOrigin, 'null');
    assert.equal(isolationReport.parentDocError, 'SecurityError');
    assert.equal(isolationReport.localStorageError, 'SecurityError');
    assert.ok(
      isolationReport.cookieResult.threw
        ? isolationReport.cookieResult.name === 'SecurityError'
        : isolationReport.cookieResult.value === '',
      'opaque sandbox frame must never observe parent cookies',
    );
    assert.equal(isolationReport.fetchError, 'TypeError');
    assert.equal(isolationReport.wsClosedOrError, true);
    assert.equal(isolationReport.windowOpenReturnedNull, true);
    assert.equal(isolationReport.externalScriptBlocked, true);
    assert.equal(isolationReport.inlineDataImgLoaded, true);
    assert.deepEqual(probeHits, [], 'zero network probes may reach the server from SandboxLocal');

    // 2. Self-navigation inside /plugin-sandbox.html triggers parent load watchdog kill!
    const navState = await page.evaluate(async () => {
      const { pool, mountSandboxEsmSurface } = window.__RSI_E2E__;
      const container = document.createElement('div');
      document.getElementById('root').replaceChildren(container);

      const mounted = mountSandboxEsmSurface({
        doc: document,
        container,
        pool,
        isDesktop: false,
        requireReadConfirmation: true,
        spec: {
          revision: 1,
          title: 'Rogue Navigator',
          moduleJs: `export function render() { setTimeout(() => { window.location.href = "/plugin-sandbox.html?rogue=1"; }, 10); }`,
          capabilities: [],
          theme: 'light',
        },
        callbacks: {
          isActionValid: () => true,
          prefillPrompt: () => {},
          openDiff: async () => {},
          copyText: async () => {},
          readWorkspaceText: async p => ({ path: p, text: '', truncated: false }),
          onCloseRequest: () => {},
        },
        labels: {
          desktopDisabled: 'Disabled',
          capacityReached: 'Capacity',
          initTimeout: 'Surface did not initialize',
          navigationBlocked: 'Surface terminated: unexpected navigation blocked',
          retryMount: 'Retry Mount',
          closeSurface: 'Close',
          confirmReadPrompt: p => p,
          allowRead: 'Allow Read',
          denyRead: 'Deny',
        },
      });

      await new Promise((resolveNav, rejectNav) => {
        const deadline = Date.now() + 5000;
        const poll = () => {
          const diag = container.querySelector('[data-sandbox-state]');
          if (diag) resolveNav(null);
          else if (Date.now() > deadline) rejectNav(new Error('watchdog did not fire'));
          else setTimeout(poll, 20);
        };
        poll();
      });

      const state = container.querySelector('[data-sandbox-state]')?.getAttribute('data-sandbox-state');
      const remainingIframes = container.querySelectorAll('iframe').length;
      mounted.dispose();
      return { state, remainingIframes };
    });
    assert.equal(navState.state, 'navigation_blocked');
    assert.equal(navState.remainingIframes, 0);

    // 3. Async hang timeout transitions to `init_timeout` + historical `sandbox_esm` renders zero iframes!
    const recoveryReport = await page.evaluate(async () => {
      const { pool, mountSandboxEsmSurface, renderHistoricalSurfaceEntry } = window.__RSI_E2E__;
      const container = document.createElement('div');
      document.getElementById('root').replaceChildren(container);

      const mounted = mountSandboxEsmSurface({
        doc: document,
        container,
        pool,
        isDesktop: false,
        requireReadConfirmation: true,
        initTimeoutMs: 120,
        spec: {
          revision: 1,
          title: 'Async Hang',
          moduleJs: `export async function render() { await new Promise(() => {}); }`,
          capabilities: [],
          theme: 'light',
        },
        callbacks: {
          isActionValid: () => true,
          prefillPrompt: () => {},
          openDiff: async () => {},
          copyText: async () => {},
          readWorkspaceText: async p => ({ path: p, text: '', truncated: false }),
          onCloseRequest: () => {},
        },
        labels: {
          desktopDisabled: 'Disabled',
          capacityReached: 'Capacity',
          initTimeout: 'Surface did not initialize',
          navigationBlocked: 'Surface terminated: unexpected navigation blocked',
          retryMount: 'Retry Mount',
          closeSurface: 'Close',
          confirmReadPrompt: p => p,
          allowRead: 'Allow Read',
          denyRead: 'Deny',
        },
      });

      await new Promise(r => setTimeout(r, 220));
      const timeoutState = container
        .querySelector('[data-sandbox-state]')
        ?.getAttribute('data-sandbox-state');
      mounted.dispose();

      const histEl = renderHistoricalSurfaceEntry(document, {
        kind: 'sandbox_esm',
        surfaceId: 'old_sbx',
        title: 'Historical Hang',
      });
      document.getElementById('root').replaceChildren(histEl);
      const histIframes = document.querySelectorAll('iframe').length;
      return { timeoutState, histIframes, histKind: histEl.dataset.historicalSurfaceKind };
    });
    assert.equal(recoveryReport.timeoutState, 'init_timeout');
    assert.equal(recoveryReport.histIframes, 0);
    assert.equal(recoveryReport.histKind, 'sandbox_esm');
  } finally {
    await browser.close();
    await new Promise(r => server.close(r));
    await rm(buildDir, { recursive: true, force: true });
  }
});
