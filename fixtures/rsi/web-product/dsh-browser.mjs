import assert from 'node:assert/strict';
import { wireDescriptor } from '../../../apps/devtools/wire-descriptors.mjs';

const descriptors = new Map();
function descriptor(relativePath) {
  let cached = descriptors.get(relativePath);
  if (!cached) {
    cached = wireDescriptor(new URL(relativePath, import.meta.url));
    descriptors.set(relativePath, cached);
  }
  return cached;
}

export const protocols = {
  get api() { return descriptor('../../../crates/rsi-api/protocol/wire-contract.json'); },
  get session() { return descriptor('../../../crates/rsi/session-api/wire-contract.json'); },
  get configuration() { return descriptor('../../../crates/rsi/configuration-api/wire-contract.json'); },
  get picker() { return descriptor('../../../crates/rsi/directory-picker-api/wire-contract.json'); },
  get automation() { return descriptor('../../../crates/rsi/automation-api/wire-contract.json'); },
  get acp() { return descriptor('../../../crates/rsi-acp/api/wire-contract.json'); },
  get ui() { return descriptor('../../../crates/rsi/ui-api/wire-contract.json'); },
  get history() { return descriptor('../../../crates/rsi/history-api/wire-contract.json'); },
  get review() { return descriptor('../../../crates/rsi/workspace-review-api/wire-contract.json'); },
  get settings() { return descriptor('../../../crates/rsi-settings/api/wire-contract.json'); },
};

export async function openBrowserPage(engine, errors, viewport = { width: 1440, height: 980 }) {
  const browser = await engine.launch({ headless: true });
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport });
    const page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));
    return { browser, context, page };
  } catch (error) {
    try {
      await browser.close();
    } catch (cleanup) {
      throw new AggregateError([error, cleanup], error.message, { cause: error });
    }
    throw error;
  }
}

export async function waitForWorkbench(page, timeout = 30_000) {
  await page.waitForURL(url => url.pathname.startsWith('/document/'), { timeout });
  assert.equal(new URL(page.url()).hash, '', 'launch fragment must never reach /document/');
  await page.waitForFunction(
    () => {
      const root = document.querySelector('#root') ?? document.body;
      return Boolean(root && root.children.length > 0 && document.readyState !== 'loading');
    },
    null,
    { timeout },
  );
}

export async function connectWithDeviceReceipt(page, origin, receipt) {
  await page.goto(origin);
  const loginPanel = page.locator('#login-panel');
  await loginPanel.waitFor({ state: 'visible', timeout: 30_000 });
  const input = page.locator('#receipt');
  await input.fill(JSON.stringify(receipt));
  await page.locator('#connect-button').click();
  await waitForWorkbench(page);
  assert.equal(await page.evaluate(() => document.cookie), '', 'session cookie must stay HttpOnly');
}

export async function connectWithLocalLaunch(page, launchUrl) {
  await page.goto(launchUrl);
  await waitForWorkbench(page);
  assert.equal(await page.evaluate(() => document.cookie), '', 'session cookie must stay HttpOnly');
}

export async function disconnectBrowser(page) {
  const status = await page.evaluate(async () => {
    const response = await fetch('/api/v2/logout', {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'x-rsi-csrf': '1' },
    });
    return response.status;
  });
  assert([200, 204].includes(status), `unexpected logout status ${status}`);
  await page.goto(new URL('/', page.url()).href);
  await page.locator('#login-panel').waitFor({ state: 'visible', timeout: 15_000 });
}

export async function readCallerIdentity(page) {
  const caller = await rsiApi(page, protocols.api, 'connection', 'caller', 1, 'read', {});
  assert.equal(caller.status, 200, JSON.stringify(caller.body));
  const desc = await rsiApi(page, protocols.api, 'connection', 'describe', 1, 'read', {});
  assert.equal(desc.status, 200, JSON.stringify(desc.body));
  const deviceId = caller.body?.caller?.id ?? caller.body?.id ?? caller.body?.device_id;
  return {
    caller: caller.body,
    deviceId,
    host_epoch: desc.body.host_epoch,
    endpoint_id: desc.body.endpoint_id,
  };
}

export async function rsiApi(page, descriptorObj, resource, operation, opVersion, kind, payload, extraHeaders = {}) {
  return page.evaluate(
    async ({ path, payload, extraHeaders }) => {
      const response = await fetch(path, {
        method: 'POST',
        credentials: 'same-origin',
        headers: {
          'content-type': 'application/json',
          'x-rsi-csrf': '1',
          'x-rsi-wire-version': '2',
          ...extraHeaders,
        },
        body: JSON.stringify(payload ?? {}),
      });
      const text = await response.text();
      let body = null;
      try {
        body = text ? JSON.parse(text) : null;
      } catch {
        body = text;
      }
      return { status: response.status, body };
    },
    {
      path: `/api/v2/${descriptorObj.name}/${descriptorObj.version}/${resource}/${operation}/${opVersion}/${kind}`,
      payload,
      extraHeaders,
    },
  );
}

/** Invoke a Typert unary RPC (`POST /api/<endpoint>`) inside the authenticated browser page. */
export async function typertRpc(page, endpoint, args = {}) {
  return page.evaluate(
    async ({ endpoint, args }) => {
      const response = await fetch(`/api/${endpoint}`, {
        method: 'POST',
        credentials: 'same-origin',
        headers: {
          'content-type': 'application/json',
          'x-rsi-csrf': '1',
        },
        body: JSON.stringify({ rpcId: '1', payload: { args } }),
      });
      const data = await response.json();
      return { status: response.status, result: data?.result ?? data };
    },
    { endpoint, args },
  );
}
