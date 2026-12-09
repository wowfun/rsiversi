import { chromium } from '../web-product/node_modules/playwright/index.mjs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';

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
const promptText = opts.prompt || 'Desktop Windows conversation verified.';
const expectedReply = opts.expected || 'Desktop conversation verified.';
const sessionIdArg = opts.session || '';
const expectedOrigin = opts.origin || '';
const isLive = opts.live === true || opts.live === '1';
const protocol = JSON.parse(await readFile(opts.protocol, 'utf8'));

const browser = await connectWithRetry(cdpUrl);
try {
  const page = await findWorkbenchPage(browser);

  const hello = await page.evaluate(async (proto) => {
    try {
      const value = await window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'hello' } }));
      return { ok: true, value };
    } catch (error) {
      return { ok: false, error: String(error) };
    }
  }, protocol);
  if (!hello.ok) throw new Error(`Desktop bridge hello failed: ${JSON.stringify(hello)}`);

  const iframeRefusal = await page.evaluate(async () => {
    const checkFrame = (src) => new Promise((resolve) => {
      const frame = document.createElement('iframe');
      frame.setAttribute('sandbox', 'allow-scripts');
      frame.src = src;
      frame.style.display = 'none';
      const timer = setTimeout(() => {
        frame.remove();
        resolve({ src, refused: true, reason: 'opaque-sandbox-isolated' });
      }, 1500);
      frame.addEventListener('load', () => {
        clearTimeout(timer);
        let directInvoke = false;
        let tauriInternals = false;
        try {
          directInvoke = Boolean(frame.contentWindow?.__RSI_DESKTOP_INVOKE__);
          tauriInternals = Boolean(frame.contentWindow?.__TAURI_INTERNALS__);
        } catch {
          // Cross-origin opaque frame access threw SecurityError as required.
        }
        frame.remove();
        resolve({ src, refused: !directInvoke && !tauriInternals, directInvoke, tauriInternals });
      }, { once: true });
      document.body.appendChild(frame);
    });
    return Promise.all([checkFrame('/preview-local.html'), checkFrame('/plugin-sandbox.html')]);
  });
  if (!iframeRefusal.every((item) => item.refused)) {
    throw new Error(`Child iframe bridge refusal failed: ${JSON.stringify(iframeRefusal)}`);
  }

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

  let sessionId = sessionIdArg;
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
    const waitMs = isLive ? 360000 : 45000;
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
    await page.screenshot({ path: join(reportDir, 'conversation.png') });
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
    await page.screenshot({ path: join(reportDir, 'restarted.png') });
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

  await page.evaluate((proto) => {
    setTimeout(() => {
      window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'request_close' } }));
    }, 0);
  }, protocol);

  const summary = {
    ok: true,
    mode,
    origin,
    sessionId,
    hello,
    iframeRefusal,
    retired,
    geometry,
    negotiated,
  };
  await writeFile(join(reportDir, `cdp-${mode}.json`), JSON.stringify(summary, null, 2));
  process.stdout.write(JSON.stringify(summary) + '\n');
} finally {
  await browser.close().catch(() => {});
}
