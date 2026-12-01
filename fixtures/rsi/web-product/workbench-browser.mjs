import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { wireDescriptor } from '../../../apps/devtools/wire-descriptors.mjs';

export const protocols = Object.freeze({
  api: wireDescriptor(new URL('../../../crates/rsi-api/protocol/wire-contract.json', import.meta.url)),
  session: wireDescriptor(new URL('../../../crates/rsi/session-api/wire-contract.json', import.meta.url)),
  workspace: wireDescriptor(new URL('../../../crates/rsi-workspace/api/wire-contract.json', import.meta.url)),
  workspaceDefault: wireDescriptor(new URL('../../../crates/rsi/workspace-default-api/wire-contract.json', import.meta.url)),
  files: wireDescriptor(new URL('../../../crates/rsi/session-files/wire-contract.json', import.meta.url)),
  configuration: wireDescriptor(new URL('../../../crates/rsi/configuration-api/wire-contract.json', import.meta.url)),
  picker: wireDescriptor(new URL('../../../crates/rsi/directory-picker-api/wire-contract.json', import.meta.url)),
  automation: wireDescriptor(new URL('../../../crates/rsi/automation-api/wire-contract.json', import.meta.url)),
  acp: wireDescriptor(new URL('../../../crates/rsi-acp/api/wire-contract.json', import.meta.url)),
  ui: wireDescriptor(new URL('../../../crates/rsi/ui-api/wire-contract.json', import.meta.url)),
  history: wireDescriptor(new URL('../../../crates/rsi/history-api/wire-contract.json', import.meta.url)),
  review: wireDescriptor(new URL('../../../crates/rsi/workspace-review-api/wire-contract.json', import.meta.url)),
  settings: wireDescriptor(new URL('../../../crates/rsi-settings/api/wire-contract.json', import.meta.url)),
});

const hostEpochs = new WeakMap();

export function launchBrowserOptions(extra = {}) {
  const executablePath = process.env.RSI_PLAYWRIGHT_EXECUTABLE_PATH;
  return {
    headless: true,
    ...(executablePath ? { executablePath } : {}),
    ...extra,
  };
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

export async function waitForWorkbench(page) {
  if (!new URL(page.url()).pathname.startsWith('/document/')) {
    await page.waitForURL(url => url.pathname.startsWith('/document/'));
  }
  await page.waitForFunction(() => Boolean(document.querySelector('#root')?.childElementCount));
}

export async function connectWithDeviceReceipt(page, origin, receipt) {
  hostEpochs.delete(page);
  await page.goto(origin);
  await page.locator('#receipt').waitFor({ state: 'visible' });
  await page.locator('#receipt').fill(typeof receipt === 'string' ? receipt : JSON.stringify(receipt));
  await page.locator('#connect-button').click();
  await page.waitForURL(url => url.pathname.startsWith('/document/'));
  await waitForWorkbench(page);
  const jsCookie = await page.evaluate(() => document.cookie);
  assert(!jsCookie.includes('rsi_session'), 'HttpOnly session cookie must not be visible to document.cookie');
}

export async function connectWithLocalLaunch(page, launchUrl) {
  hostEpochs.delete(page);
  await page.goto(launchUrl);
  await page.waitForURL(url => url.pathname.startsWith('/document/'));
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

async function rawFetchJson(page, path, payload, extraHeaders = {}) {
  return page.evaluate(
    async ({ targetPath, requestPayload, headers }) => {
      const response = await fetch(targetPath, {
        method: 'POST',
        credentials: 'same-origin',
        headers: {
          'content-type': 'application/json',
          'x-rsi-wire-version': '2',
          'x-rsi-csrf': '1',
          ...headers,
        },
        body: JSON.stringify(requestPayload),
      });
      const rawText = await response.text();
      let body = null;
      if (rawText.length > 0) {
        try {
          body = JSON.parse(rawText);
        } catch {
          body = rawText;
        }
      }
      return {
        status: response.status,
        rawText,
        body,
      };
    },
    { targetPath: path, requestPayload: payload, headers: extraHeaders },
  );
}

async function ensureHostEpoch(page) {
  const cached = hostEpochs.get(page);
  if (cached) return cached;
  const desc = await rawFetchJson(
    page,
    `/api/v2/${protocols.api.name}/${protocols.api.version}/connection/describe/1/read`,
    { wire_version: 2 },
  );
  assert.equal(desc.status, 200, `connection/describe failed: ${desc.rawText}`);
  const epoch = desc.body?.host_epoch;
  assert(typeof epoch === 'string' && epoch.length > 0, 'missing host_epoch');
  hostEpochs.set(page, epoch);
  return epoch;
}

export async function rsiApi(page, protocol, domain, operation, version, effect, payload, extraHeaders = {}) {
  const headers = { ...extraHeaders };
  if (!(domain === 'connection' && operation === 'describe') && !headers['x-rsi-host-epoch']) {
    headers['x-rsi-host-epoch'] = await ensureHostEpoch(page);
  }
  const path = `/api/v2/${protocol.name}/${protocol.version}/${domain}/${operation}/${version}/${effect}`;
  let response = await rawFetchJson(page, path, payload, headers);
  if (response.status === 409 && !extraHeaders['x-rsi-host-epoch']) {
    hostEpochs.delete(page);
    headers['x-rsi-host-epoch'] = await ensureHostEpoch(page);
    response = await rawFetchJson(page, path, payload, headers);
  }
  return response;
}

export async function readCallerIdentity(page) {
  const host_epoch = await ensureHostEpoch(page);
  const callerResp = await rsiApi(page, protocols.api, 'connection', 'caller', 1, 'read', {}, { 'x-rsi-host-epoch': host_epoch });
  assert.equal(callerResp.status, 200, `connection/caller failed: ${callerResp.rawText}`);
  const caller = callerResp.body ?? {};
  const principal = caller.principal ?? {};
  const deviceId =
    principal.kind === 'device'
      ? principal.id
      : typeof caller.device_id === 'string'
        ? caller.device_id
        : typeof caller.id === 'string'
          ? caller.id
          : null;
  return { host_epoch, caller, deviceId };
}

export async function rsiStream(page, protocol, domain, operation, version, payload, maxItems = 512) {
  const { deviceId, host_epoch } = await readCallerIdentity(page);
  const path = `/api/v2/${protocol.name}/${protocol.version}/${domain}/${operation}/${version}/stream`;
  return page.evaluate(
    async ({ streamPath, streamPayload, subprotocol, limit }) => {
      const wsProto = location.protocol === 'https:' ? 'wss:' : 'ws:';
      const url = `${wsProto}//${location.host}/api/v2/mux`;
      const encoder = new TextEncoder();
      const decoder = new TextDecoder();

      function encodeFrame(kind, muxId, jsonBytes, binBytes = new Uint8Array(0)) {
        const out = new Uint8Array(13 + jsonBytes.byteLength + binBytes.byteLength);
        const view = new DataView(out.buffer);
        out[0] = kind;
        view.setUint32(1, muxId, false);
        view.setUint32(5, jsonBytes.byteLength, false);
        view.setUint32(9, binBytes.byteLength, false);
        out.set(jsonBytes, 13);
        out.set(binBytes, 13 + jsonBytes.byteLength);
        return out;
      }

      return new Promise((resolve, reject) => {
        const ws = new WebSocket(url, [subprotocol]);
        ws.binaryType = 'arraybuffer';
        const items = [];
        let delivered = 0;
        let settled = false;

        ws.onopen = () => {
          const headerBytes = encoder.encode(JSON.stringify({ path: streamPath }));
          const bodyBytes = encoder.encode(JSON.stringify(streamPayload));
          ws.send(encodeFrame(0x01, 1, headerBytes, bodyBytes));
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
          if (settled || !(event.data instanceof ArrayBuffer)) return;
          const bytes = new Uint8Array(event.data);
          if (bytes.byteLength < 13) return;
          const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
          const kind = bytes[0];
          const muxId = view.getUint32(1, false);
          const jsonLen = view.getUint32(5, false);
          const jsonText = jsonLen > 0 ? decoder.decode(bytes.subarray(13, 13 + jsonLen)) : '';

          if (kind === 0x84) {
            // StreamReady
            return;
          }
          if (kind === 0x85) {
            items.push(JSON.parse(jsonText));
            delivered += 1;
            if (delivered >= 4) {
              const creditsBytes = encoder.encode(JSON.stringify({ credits: delivered }));
              delivered = 0;
              ws.send(encodeFrame(0x06, muxId, creditsBytes));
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
        };
      });
    },
    {
      streamPath: path,
      streamPayload: payload,
      subprotocol: `rsi-mux-v1.${deviceId}.${host_epoch}`,
      limit: maxItems,
    },
  );
}

export async function registerWorkspace(page, cwd) {
  const initialKey = createHash('sha256').update(cwd, 'utf8').digest('hex');
  let resp = await rsiApi(page, protocols.workspace, 'workspace', 'register', 6, 'mutation', {
    location: { kind: 'local' },
    path: cwd,
  });
  if (resp.status !== 200) {
    resp = await rsiApi(page, protocols.workspace, 'workspace', 'find', 6, 'read', {
      key: initialKey,
    });
  }
  assert.equal(resp.status, 200, `workspace register/find failed: ${resp.rawText}`);
  const record = resp.body;
  const canonicalPath = record?.coordinates?.path ?? cwd;
  const workspaceKey = createHash('sha256').update(canonicalPath, 'utf8').digest('hex');
  return {
    id: record.id,
    path: canonicalPath,
    workspaceKey,
    record,
  };
}

export async function attachSession(page, sessionId) {
  const resp = await rsiApi(page, protocols.session, 'session', 'attach', 9, 'read', {
    session_id: sessionId,
  });
  assert.equal(resp.status, 200, `session/attach failed: ${resp.rawText}`);
  const header_key = createHash('sha256').update(resp.rawText, 'utf8').digest('hex');
  return {
    target: { session_id: sessionId, header_key },
    header: resp.body,
  };
}

export async function createWorkspaceSession(page, cwd, fork = null) {
  const workspace = await registerWorkspace(page, cwd);
  const sessionId = `sess_${randomBytes(12).toString('hex')}`;
  const req = {
    workspace_id: workspace.id,
    session_id: sessionId,
    agent_preset_id: null,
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
  const { target } = await attachSession(page, sessionId);
  const resp = await rsiApi(page, protocols.session, 'session', 'submit', 7, 'mutation', {
    target,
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

export async function readSessionSummary(page, sessionId) {
  const resp = await rsiApi(page, protocols.session, 'session', 'read-summary', 1, 'read', {
    session_id: sessionId,
  });
  assert.equal(resp.status, 200, `session/read-summary failed: ${resp.rawText}`);
  return resp.body;
}

export async function readSessionHistory(page, sessionId, limit = 128) {
  const { target } = await attachSession(page, sessionId);
  const resp = await rsiApi(page, protocols.session, 'session', 'history', 7, 'read', {
    target,
    input: { before: null, limit },
  });
  assert.equal(resp.status, 200, `session/history failed: ${resp.rawText}`);
  return resp.body?.body ?? resp.body;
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

export async function listRecentSessions(page, limit = 50) {
  const resp = await rsiApi(page, protocols.session, 'session', 'recent', 11, 'read', {
    after: null,
    limit,
  });
  assert.equal(resp.status, 200, `session/recent failed: ${resp.rawText}`);
  return resp.body;
}

export async function cancelSession(page, sessionId, keepInbox = false) {
  const { target } = await attachSession(page, sessionId);
  return rsiApi(page, protocols.session, 'session', 'cancel', 4, 'mutation', {
    target,
    input: {
      target: { kind: 'session', id: { keep_inbox: keepInbox } },
      reason: 'user',
    },
  });
}

export async function exportSession(
  page,
  sessionId,
  options = { format: 'markdown', include: ['header', 'messages'] },
) {
  const { target } = await attachSession(page, sessionId);
  const frames = await rsiStream(page, protocols.session, 'session', 'export', 1, {
    target,
    input: options,
  });
  const events = frames.map(frame => frame?.body ?? frame);
  assert(events.length >= 2, `expected start and complete export events, got ${events.length}`);
  const start = events[0];
  const complete = events.at(-1);
  assert.equal(start.type, 'start');
  assert.equal(complete.type, 'complete');
  let text = '';
  for (const event of events.slice(1, -1)) {
    assert.equal(event.type, 'chunk');
    text += event.text;
  }
  const actualSha256 = createHash('sha256').update(text, 'utf8').digest('hex');
  assert.equal(actualSha256, complete.sha256, 'export stream SHA-256 mismatch');
  return { start, complete, text, events };
}

export async function openSessionTerminal(page, sessionId, cols = 80, rows = 24) {
  const { target } = await attachSession(page, sessionId);
  const key = `term_${randomBytes(8).toString('hex')}`;
  const resp = await rsiApi(page, protocols.session, 'session', 'terminal', 3, 'mutation', {
    target,
    input: {
      type: 'create',
      key,
      size: { cols, rows },
    },
  });
  return { key, status: resp.status, body: resp.body?.body ?? resp.body };
}

export async function writeSessionTerminal(page, sessionId, attachment, text) {
  const { target } = await attachSession(page, sessionId);
  const bytes = Array.from(Buffer.from(text, 'utf8'));
  return rsiApi(page, protocols.session, 'session', 'terminal-input', 1, 'mutation', {
    target,
    input: {
      type: 'operate',
      operation: {
        type: 'input',
        terminal: attachment.terminal.id,
        attachment: attachment.id,
        epoch: attachment.epoch,
        sequence: 1,
        bytes,
      },
    },
  });
}

export async function closeSessionTerminal(page, sessionId, key) {
  const { target } = await attachSession(page, sessionId);
  return rsiApi(page, protocols.session, 'session', 'terminal', 3, 'mutation', {
    target,
    input: {
      type: 'close_key',
      key,
    },
  });
}

export async function searchConversationHistory(page, workspaceKey, sessionId, query) {
  const scope = {
    workspace: workspaceKey,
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

export async function readWorkspaceReviewDiff(page, workspaceKey, sessionId, relPath) {
  const scope = {
    workspace: workspaceKey,
    conversation: { kind: 'native', id: sessionId },
  };
  let latest = null;
  for (let attempt = 0; attempt < 100; attempt += 1) {
    const listed = await rsiApi(page, protocols.review, 'workspace_review', 'list', 1, 'read', {
      operation: 'list',
      scope,
      after: null,
    });
    assert.equal(listed.status, 200, `workspace_review/list failed: ${listed.rawText}`);
    const items = listed.body?.items ?? [];
    const candidate = items.at(-1);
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
