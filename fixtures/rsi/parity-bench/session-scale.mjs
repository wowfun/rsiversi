import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdir, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { startService, waitUntil } from '../web-product/service.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import {
  connectWithLocalLaunch,
  isSessionSettled,
  launchBrowserOptions,
  protocols,
  registerWorkspace,
  rsiApi,
  submitSessionPrompt,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';
import {
  configureReferenceWorkspace,
  launchShell,
  seedReferenceCorpus,
} from './shell-process.mjs';
import { verifyFlatListOrder } from './flat-list-order.mjs';
import { instrumentBrowserOperations, readBrowserCalls } from './browser-operations.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const ceremonyOnly = process.argv.includes('--ceremony');
const captureScreenshots = process.argv.includes('--screenshots');

const LIST_COUNT = 3000;
const FTS_COUNT = 1000;
const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;
const SCROLL_STEPS = 24;

async function recordPhase(name, result) {
  const pass = ceremonyOnly ? 'ceremony' : 'timing';
  await writeFile(join(report, name + '-' + pass + '.json'), JSON.stringify(result, null, 2) + '\n');
  return result;
}

function pad5(n) {
  return String(n).padStart(5, '0');
}

function pad4(n) {
  return String(n).padStart(4, '0');
}

const COLD_TARGETS = [
  { sessionNum: 111, token: 'FTS_COLD_BODY_TOKEN_ALPHA_0' },
  { sessionNum: 222, token: 'FTS_COLD_BODY_TOKEN_ALPHA_1' },
  { sessionNum: 333, token: 'FTS_COLD_BODY_TOKEN_ALPHA_2' },
  { sessionNum: 444, token: 'FTS_COLD_BODY_TOKEN_ALPHA_3' },
  { sessionNum: 555, token: 'FTS_COLD_BODY_TOKEN_ALPHA_4' },
  { sessionNum: 666, token: 'FTS_COLD_BODY_TOKEN_ALPHA_5' },
];

const WARM_TARGETS = [
  { sessionNum: 150, token: 'FTS_WARM_BODY_TOKEN_BETA_0' },
  { sessionNum: 350, token: 'FTS_WARM_BODY_TOKEN_BETA_1' },
  { sessionNum: 550, token: 'FTS_WARM_BODY_TOKEN_BETA_2' },
  { sessionNum: 750, token: 'FTS_WARM_BODY_TOKEN_BETA_3' },
  { sessionNum: 850, token: 'FTS_WARM_BODY_TOKEN_BETA_4' },
  { sessionNum: 950, token: 'FTS_WARM_BODY_TOKEN_BETA_5' },
];

function buildFtsBodyMap() {
  const coldBySession = new Map(COLD_TARGETS.map(t => [t.sessionNum, t.token]));
  const warmBySession = new Map(WARM_TARGETS.map(t => [t.sessionNum, t.token]));
  const rows = [];
  for (let i = 1; i <= FTS_COUNT; i++) {
    const id = `fts-${pad4(i)}`;
    const title = `History Session ${pad4(i)}`;
    const extras = [];
    if (coldBySession.has(i)) extras.push(`marker=${coldBySession.get(i)}`);
    if (warmBySession.has(i)) extras.push(`marker=${warmBySession.get(i)}`);
    const prompt = `${title} — FTS_SEED_${pad4(i)}: inspect deterministic log segment ${i} shard ${i % 17}`;
    const reply =
      `Deterministic body report for segment ${pad4(i)} across cluster node ${i % 13}. ` +
      `${extras.join(' ')} ` +
      'Verified lexical indexing coverage, bounded pagination cursor stability, and deterministic snippet preview alignment. '.repeat(5);
    rows.push({ index: i, id, title, prompt, reply });
  }
  return rows;
}

/* ---------- Fast Loopback SSE Server for Native Seeding ---------- */

async function startFastSeedModelServer(ftsRowsByNum) {
  const sockets = new Set();
  const server = createServer(async (req, res) => {
    try {
      const bufs = [];
      for await (const chunk of req) bufs.push(chunk);
      const body = JSON.parse(Buffer.concat(bufs).toString('utf8'));
      const messages = Array.isArray(body.messages) ? body.messages : [];
      const prevAssistant = messages.findLastIndex(m => m?.role === 'assistant' && !m?.tool_calls?.length);
      const promptParts = [];
      for (let i = prevAssistant + 1; i < messages.length; i++) {
        const msg = messages[i];
        if (msg?.role !== 'user') continue;
        if (typeof msg.content === 'string') promptParts.push(msg.content);
        else if (Array.isArray(msg.content)) {
          for (const p of msg.content) {
            if (typeof p?.text === 'string') promptParts.push(p.text);
          }
        }
      }
      const prompt = promptParts.join('\n');

      if (req.method !== 'POST' || req.url !== '/v1/chat/completions') {
        res.writeHead(404).end();
        return;
      }

      let content = 'Deterministic seed reply.';
      const ftsMatch = /FTS_SEED_(\d{4})/.exec(prompt);
      if (ftsMatch) {
        const row = ftsRowsByNum.get(Number(ftsMatch[1]));
        if (row) content = row.reply;
      } else if (prompt.includes('REVOKED_SCOPE_SEED')) {
        content = 'Protected revoked workspace message containing FTS_REVOKED_ONLY_TOKEN_991 for visibility test.';
      }

      res.writeHead(200, {
        'content-type': 'text/event-stream; charset=utf-8',
        'cache-control': 'no-cache',
      });
      res.write(`data: ${JSON.stringify({ choices: [{ delta: { role: 'assistant', content }, finish_reason: null }] })}\n\n`);
      res.end(
        `data: ${JSON.stringify({
          choices: [{ delta: {}, finish_reason: 'stop' }],
          usage: { prompt_tokens: 16, completion_tokens: 96 },
        })}\n\ndata: [DONE]\n\n`,
      );
    } catch {
      if (!res.headersSent) res.writeHead(400);
      res.end();
    }
  });
  server.on('connection', s => {
    s.setNoDelay(true);
    sockets.add(s);
    s.on('close', () => sockets.delete(s));
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    origin: `http://127.0.0.1:${server.address().port}`,
    async close() {
      const closed = new Promise(resolve => server.close(resolve));
      for (const s of sockets) s.destroy();
      await closed;
    },
  };
}

/* ---------- Cross-Platform ACP External Invalidation Peer Script ---------- */

async function writeAcpInvalidationPeer(filePath) {
  const sdkEntry = resolve('fixtures/rsi/acp/node_modules/@agentclientprotocol/sdk/dist/acp.js');
  const sdkUrl = pathToFileURL(sdkEntry).href;
  const source = `
import { Readable, Writable } from 'node:stream';
import { AgentSideConnection, ndJsonStream, PROTOCOL_VERSION } from ${JSON.stringify(sdkUrl)};

let sessionSeq = 0;
const connection = new AgentSideConnection(peer => ({
  async initialize() {
    return {
      protocolVersion: PROTOCOL_VERSION,
      agentCapabilities: { loadSession: true, sessionCapabilities: { resume: {}, close: {} } },
    };
  },
  async newSession() {
    sessionSeq += 1;
    return { sessionId: 'bench-ext-' + sessionSeq };
  },
  async resumeSession() {
    return {};
  },
  async loadSession() {
    return {};
  },
  async prompt(params) {
    const promptText = params.prompt?.[0]?.text || '';
    const token = promptText.includes('emit-epoch-2')
      ? 'EXT_EPOCH_2_TOKEN_883'
      : 'EXT_EPOCH_1_TOKEN_882';
    await peer.sessionUpdate({
      sessionId: params.sessionId,
      update: {
        sessionUpdate: 'agent_message_chunk',
        content: { type: 'text', text: 'External peer observation payload: ' + token },
      },
    });
    return { stopReason: 'end_turn' };
  },
  async cancel() {},
  async closeSession() {
    return {};
  },
}), ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin)));
await connection.closed;
`;
  await writeFile(filePath, source, 'utf8');
}

/* ---------- In-Browser Hit-Testable Timing Helpers ---------- */

async function armFlatListTimer(page, mode, newestKey, oldestKey) {
  await page.evaluate(({ mode, newestKey, oldestKey, steps }) => {
    window.__flatListSample = new Promise((resolve, reject) => {
      document.addEventListener('click', async () => {
        const start = performance.now();
        const frame = () => new Promise(requestAnimationFrame);
        const find = key => document.querySelector(`[data-row-key="${key}"]`);
        const hitCenter = row => {
          if (!row) return false;
          const rect = row.getBoundingClientRect();
          return rect.width > 0 && rect.height > 0 && row.contains(
            document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2),
          );
        };
        const beforeDeadline = () => {
          if (performance.now() - start >= 60_000) throw new Error('Flat list did not reach ' + (oldestKey ?? newestKey));
        };
        try {
          await Promise.resolve();
          for (;;) {
            const row = find(newestKey);
            const tree = row?.closest('[role="tree"]');
            if (tree?.querySelector('[data-row-key]') === row && row && hitCenter(row) &&
                (mode === 'reference' || row.closest('.rsi-session-flat-tree'))) break;
            beforeDeadline();
            await frame();
          }
          if (!oldestKey) return resolve({ms: performance.now() - start});
          const scroller = document.querySelector(mode === 'native' ? '.rsi-session-scroll' : '[data-sidebar-list-area]');
          if (!scroller) throw new Error('Missing flat-list scrollport');
          if (mode === 'reference') {
            const outer = document.querySelector('[data-sidebar-scrollport]');
            if (outer && outer.scrollHeight > outer.clientHeight) {
              outer.scrollTop = outer.scrollHeight;
              while (getComputedStyle(scroller).overflowY === 'hidden') {
                beforeDeadline();
                await frame();
              }
            }
          }
          const max = scroller.scrollHeight - scroller.clientHeight;
          const rect = scroller.getBoundingClientRect();
          for (let step = 1; step <= steps; step++) {
            scroller.scrollTop = Math.round(max * step / steps);
            scroller.dispatchEvent(new Event('scroll'));
            await Promise.resolve();
            document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
          }
          let oldest;
          for (;;) {
            oldest = find(oldestKey);
            if (oldest && !hitCenter(oldest)) oldest.scrollIntoView({block: 'nearest'});
            if (hitCenter(oldest)) break;
            beforeDeadline();
            await frame();
          }
          const ms = performance.now() - start;
          const rows = scroller.querySelectorAll('[data-row-key^="session:"]');
          resolve({ms, mounted: rows.length, ok: rows[rows.length - 1] === oldest});
        } catch (error) {
          reject(error);
        }
      }, {capture: true, once: true});
    });
  }, {mode, newestKey, oldestKey, steps: SCROLL_STEPS});
}

async function armNativeSearchTimer(page, expectedId, expectedTitle, expectedToken) {
  await page.evaluate(
    ({ expectedId, expectedTitle, expectedToken }) => {
      window.__scaleSampleMs = new Promise((resolve, reject) => {
        const onSubmitOrClick = () => {
          const start = performance.now();
          const deadline = start + 60_000;
          let observer;
          let rafId = 0;
          let done = false;

          const finish = () => {
            if (done) return;
            done = true;
            if (observer) observer.disconnect();
            if (rafId) cancelAnimationFrame(rafId);
            resolve(performance.now() - start);
          };

          const checkReady = () => {
            if (done) return true;
            const dialog = document.querySelector('dialog.rsi-history-search');
            const form = dialog?.querySelector('form');
            const busy = form?.getAttribute('aria-busy') === 'true';
            if (dialog && !busy) {
              const rows = Array.from(dialog.querySelectorAll('[data-history="messages"] > div'));
              const hit = rows.find(row => {
                const txt = row.textContent || '';
                return (txt.includes(expectedId) || txt.includes(expectedTitle)) && txt.includes(expectedToken);
              });
              if (hit) {
                const rect = hit.getBoundingClientRect();
                if (rect.width > 0 && rect.height > 0) {
                  finish();
                  return true;
                }
              }
            }
            if (performance.now() >= deadline) {
              done = true;
              if (observer) observer.disconnect();
              if (rafId) cancelAnimationFrame(rafId);
              reject(new Error(`Native FTS5 search timed out for ${expectedToken}`));
              return true;
            }
            return false;
          };

          const poll = () => {
            if (checkReady()) return;
            rafId = requestAnimationFrame(poll);
          };

          observer = new MutationObserver(() => {
            if (!done) queueMicrotask(checkReady);
          });
          observer.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
          queueMicrotask(() => {
            if (!checkReady()) rafId = requestAnimationFrame(poll);
          });
        };
        document.addEventListener('click', onSubmitOrClick, { capture: true, once: true });
      });
    },
    { expectedId, expectedTitle, expectedToken },
  );
}

async function armReferenceSearchTimer(page, expectedTitle, expectedToken) {
  await page.evaluate(
    ({ expectedTitle, expectedToken }) => {
      window.__scaleSampleMs = new Promise((resolve, reject) => {
        const onInput = () => {
          const start = performance.now();
          const deadline = start + 120_000;
          let observer;
          let rafId = 0;
          let done = false;

          const finish = () => {
            if (done) return;
            done = true;
            if (observer) observer.disconnect();
            if (rafId) cancelAnimationFrame(rafId);
            resolve(performance.now() - start);
          };

          const checkReady = () => {
            if (done) return true;
            const loading = document.querySelector('[data-sidebar-list-area] [role="status"][aria-label="Searching session history…"]');
            if (!loading) {
              const items = Array.from(
                document.querySelectorAll('[data-sidebar-list-area] [role="tree"][aria-label="Search results"] [role="treeitem"]'),
              );
              const hit = items.find(el => {
                const txt = el.textContent || '';
                return txt.includes(expectedTitle);
              });
              if (hit) {
                const rect = hit.getBoundingClientRect();
                if (rect.width > 0 && rect.height > 0) {
                  finish();
                  return true;
                }
              }
            }
            if (performance.now() >= deadline) {
              done = true;
              if (observer) observer.disconnect();
              if (rafId) cancelAnimationFrame(rafId);
              reject(new Error(`Reference FTS5 search timed out for ${expectedToken}`));
              return true;
            }
            return false;
          };

          const poll = () => {
            if (checkReady()) return;
            rafId = requestAnimationFrame(poll);
          };

          observer = new MutationObserver(() => {
            if (!done) queueMicrotask(checkReady);
          });
          observer.observe(document.body, { subtree: true, childList: true, characterData: true, attributes: true });
          queueMicrotask(() => {
            if (!checkReady()) rafId = requestAnimationFrame(poll);
          });
        };
        document.addEventListener('input', onInput, { capture: true, once: true });
      });
    },
    { expectedTitle, expectedToken },
  );
}

/* ---------- Fast In-Page Native Wave-Pipelined Seeder (96-Session Waves, <= 6 In-Flight HTTP) ---------- */

async function seedNativeSessionsInPage(page, workspaceId, specs, concurrency = 6) {
  if (!specs.length) return;
  await page.evaluate(
    async ({ workspaceId, specs, concurrency, apiProto, sessionProto }) => {
      const descRes = await fetch(
        `/api/v2/${apiProto.name}/${apiProto.version}/connection/describe/1/read`,
        {
          method: 'POST',
          credentials: 'same-origin',
          headers: {
            'content-type': 'application/json',
            'x-rsi-wire-version': '2',
            'x-rsi-csrf': '1',
          },
          body: JSON.stringify({ wire_version: 2 }),
        },
      );
      const descText = await descRes.text();
      if (descRes.status !== 200) {
        throw new Error(`connection/describe failed (${descRes.status}): ${descText}`);
      }
      const hostEpoch = JSON.parse(descText)?.host_epoch;
      if (!hostEpoch) throw new Error('missing host_epoch in connection/describe');

      const callSession = async (operation, version, effect, payload) => {
        const res = await fetch(
          `/api/v2/${sessionProto.name}/${sessionProto.version}/session/${operation}/${version}/${effect}`,
          {
            method: 'POST',
            credentials: 'same-origin',
            headers: {
              'content-type': 'application/json',
              'x-rsi-wire-version': '2',
              'x-rsi-csrf': '1',
              'x-rsi-host-epoch': hostEpoch,
            },
            body: JSON.stringify(payload),
          },
        );
        const text = await res.text();
        if (res.status !== 200) {
          throw new Error(`session/${operation} failed (${res.status}): ${text}`);
        }
        return text ? JSON.parse(text) : null;
      };

      const runWave = async (items, fn) => {
        let idx = 0;
        const n = Math.min(concurrency, items.length);
        await Promise.all(
          Array.from({ length: n }, async () => {
            while (true) {
              const cur = idx++;
              if (cur >= items.length) return;
              await fn(items[cur]);
            }
          }),
        );
      };

      const waveSize = concurrency === 1 ? 1 : 96;
      let msgSeq = 0;
      for (let start = 0; start < specs.length; start += waveSize) {
        const wave = specs.slice(start, start + waveSize);
        // Phase A: create + submit all sessions in this wave so AgentKernel executes & write-behind flushes concurrently.
        await runWave(wave, async item => {
          await callSession('create', 12, 'mutation', {
            workspace_id: workspaceId,
            session_id: item.id,
            agent_preset_id: null,
          });
          const msgId = `msg_seed_${Date.now()}_${++msgSeq}_${item.id}`;
          await callSession('submit', 8, 'mutation', {
            target: item.id,
            input: {
              origin: 'user',
              delivery: 'steer',
              message_id: msgId,
              content: [{ kind: 'text', text: item.prompt }],
              model: null,
              reasoning_effort: null,
              sandbox: null,
            },
          });
        });
        // Phase B: verify every session in this wave has settled durably before starting the next wave.
        await runWave(wave, async item => {
          const deadline = performance.now() + 60_000;
          while (performance.now() < deadline) {
            const hist = await callSession('history', 10, 'read', {
              target: item.id,
              input: { before: null, limit: 16 },
            });
            const facts = Array.isArray(hist?.body?.facts) ? hist.body.facts : [];
            let claimed = false;
            let terminal = false;
            for (const f of facts) {
              const t = f?.type ?? f?.body?.type;
              if (t === 'input_message_claimed') claimed = true;
              if (t === 'turn_terminal') terminal = true;
            }
            if (claimed && terminal) return;
            await new Promise(r => setTimeout(r, 8));
          }
          throw new Error(`Timed out settling seeded session ${item.id}`);
        });
      }
    },
    { workspaceId, specs, concurrency, apiProto: protocols.api, sessionProto: protocols.session },
  );
}

/* ---------- Native Runner (Part 1: 3,000 List, Part 2: 1,000 FTS5 + 3 Invariants) ---------- */

async function resetNativeHistoryIndex(page, workspaceKey) {
  let after = null;
  for (let guard = 0; guard < 128; guard++) {
    const res = await rsiApi(page, protocols.history, 'history', 'reset', 2, 'mutation', {
      operation: 'reset',
      scope: { kind: 'workspace', workspace: workspaceKey },
      after,
    });
    assert.equal(res.status, 200, `history/reset failed: ${res.rawText}`);
    if (!res.body?.next) break;
    after = res.body.next;
  }
}

async function runNativeList3000() {
  const listReport = join(report, 'list3000');
  await mkdir(listReport, { recursive: true });
  const modelServer = await startFastSeedModelServer(new Map());
  const service = await startService({
    binary,
    assets,
    report: listReport,
    localWeb: true,
    async configure({ config }) {
      const profilePath = join(config, 'host-profiles/fixture/host.profile.toml');
      await writeFile(
        profilePath,
        `format = 1
[[steps]]
kind = "plugin"
id = "provider"
plugin = "rsi.ai.provider.openai-compatible"
[steps.config]
deployment = "fixture"
endpoint = "${modelServer.origin}"
path = "/v1/chat/completions"
allow_image_input = true
credential = { owner = "rsi.ai.provider.openai-compatible", slot = "default" }
[steps.config.language_models.fixture-model]
context_window_tokens = 128000
default_output_reserve_tokens = 4096
max_output_reserve_tokens = 16384
`,
      );
    },
  });

  const browser = await chromium.launch(launchBrowserOptions());
  let failure;
  try {
    const context = await browser.newContext({
      ignoreHTTPSErrors: true,
      locale: 'en',
      viewport: { width: 1440, height: 900 },
    });
    if (ceremonyOnly) {
      await context.addInitScript(instrumentBrowserOperations, true);
    }
    const page = await context.newPage();
    page.setDefaultTimeout(120_000);

    await connectWithLocalLaunch(page, service.launchUrl);
    const workspace = await registerWorkspace(page, service.workspace);

    // Recency is set by real commits. Settle each turn before creating its successor.
    const specs = Array.from({length: LIST_COUNT}, (_, i) => ({
      id: `conv-${pad5(i + 1)}`,
      prompt: `Session Corpus ${pad5(i + 1)}`,
    }));
    await seedNativeSessionsInPage(page, workspace.id, specs, 1);

    await page.reload();
    await waitForWorkbench(page);

    const newestKey = `session:conv-${pad5(LIST_COUNT)}`;
    const oldestKey = `session:conv-${pad5(1)}`;
    const toggleBtn = page.locator('[data-action="toggle-session-grouping"]');
    await toggleBtn.waitFor({ state: 'visible' });

    const firstScreenSamples = [];
    const scrollBottomSamples = [];
    let firstScreenOk = true;
    let scrollBottomOk = true;
    let ceremony = null;

    const hydrateAllNativeFlatSummaries = async () => {
      const mode = await toggleBtn.getAttribute('data-group-mode');
      if (mode !== 'flat') {
        await toggleBtn.click();
        await page.waitForFunction(
          () => document.querySelector('[data-action="toggle-session-grouping"]')?.dataset.groupMode === 'flat',
        );
      }
      for (let guard = 0; guard < 200; guard++) {
        const hasMore = (await page.locator('[data-action="page-sessions"]').count()) > 0;
        if (!hasMore) break;
        await page.evaluate(() => {
          const sc = document.querySelector('.rsi-session-scroll');
          if (sc) {
            sc.scrollTop = sc.scrollHeight;
            sc.dispatchEvent(new Event('scroll'));
          }
        });
        await page.waitForTimeout(50);
      }
      assert.equal(
        await page.locator('[data-action="page-sessions"]').count(),
        0,
        'all 3,000 native session summaries must be loaded in memory',
      );
      await toggleBtn.click();
      await page.waitForFunction(
        () => document.querySelector('[data-action="toggle-session-grouping"]')?.dataset.groupMode === 'workspace',
      );
      await page.evaluate(() => {
        const sc = document.querySelector('.rsi-session-scroll');
        if (sc) sc.scrollTop = 0;
      });
    };

    // Pre-hydrate all 3,000 flat directory summaries into client memory outside timing
    // (matching Reference's in-memory 3,000 list) and reset back to grouped workspace view.
    await hydrateAllNativeFlatSummaries();

    if (ceremonyOnly) {
      await readBrowserCalls(page);
      await armFlatListTimer(page, 'native', newestKey, oldestKey);
      await toggleBtn.click();
      await page.evaluate(() => window.__flatListSample);
      ceremony = await readBrowserCalls(page);
    } else {
      const ensureWorkspaceMode = async () => {
        const mode = await toggleBtn.getAttribute('data-group-mode');
        if (mode === 'flat') {
          await toggleBtn.click();
          await page.waitForFunction(
            () =>
              document.querySelector('[data-action="toggle-session-grouping"]')?.dataset.groupMode === 'workspace' &&
              document.querySelectorAll('[data-row-key^="session:"]').length < 50,
          );
        }
        await page.evaluate(() => {
          const sc = document.querySelector('.rsi-session-scroll');
          if (sc) sc.scrollTop = 0;
        });
      };

      // Measure list_3000_first_screen (grouped workspace -> flat view switch through newest row visible).
      for (let r = 0; r < ROUNDS; r++) {
        await ensureWorkspaceMode();
        await armFlatListTimer(page, 'native', newestKey);
        await toggleBtn.click();
        const {ms} = await page.evaluate(() => window.__flatListSample);
        const mounted = await page.locator('.rsi-session-flat-row').count();
        const noPendingPage = (await page.locator('[data-action="page-sessions"]').count()) === 0;
        firstScreenOk &&= mounted > 0 && mounted <= 48 && noPendingPage;
        if (r >= WARMUP) firstScreenSamples.push(ms);
      }

      // Measure list_3000_scroll_bottom (grouped workspace -> flat view switch + 24-step progressive scroll to oldest).
      for (let r = 0; r < ROUNDS; r++) {
        await ensureWorkspaceMode();
        await armFlatListTimer(page, 'native', newestKey, oldestKey);
        await toggleBtn.click();
        const stepRes = await page.evaluate(() => window.__flatListSample);
        scrollBottomOk &&= stepRes.ok && stepRes.mounted > 0 && stepRes.mounted <= 48;
        if (r >= WARMUP) scrollBottomSamples.push(stepRes.ms);
      }
      if (captureScreenshots) {
        await page.screenshot({ path: join(report, 'list-3000.png') });
      }
      const ordered = await verifyFlatListOrder(page, product, LIST_COUNT);
      firstScreenOk &&= ordered;
      scrollBottomOk &&= ordered;

      // Verify rsi.navigation.groupBy === "flat" persists across reload (after timing so reload does not drop hydrated list).
      await page.reload();
      await waitForWorkbench(page);
      const persistedMode = await page.locator('[data-action="toggle-session-grouping"]').getAttribute('data-group-mode');
      firstScreenOk &&= persistedMode === 'flat';
      await page.locator(`[data-row-key="${newestKey}"]`).waitFor({ state: 'visible' });
    }

    await page.close();
    await context.close();
    return await recordPhase('list', { firstScreenSamples, scrollBottomSamples, firstScreenOk, scrollBottomOk, ceremony });
  } catch (err) {
    failure = err;
    throw err;
  } finally {
    await finishFixture(
      failure,
      async () => {
        try {
          await browser.close();
        } finally {
          await service.close();
        }
      },
      () => modelServer.close(),
    );
  }
}

async function runNativeFts1000(ftsRows) {
  const ftsReport = join(report, 'fts1000');
  await mkdir(ftsReport, { recursive: true });
  const ftsByNum = new Map(ftsRows.map(r => [r.index, r]));
  const modelServer = await startFastSeedModelServer(ftsByNum);
  let acpPeerPath = '';
  const service = await startService({
    binary,
    assets,
    report: ftsReport,
    localWeb: true,
    async configure({ config, workspace }) {
      acpPeerPath = join(workspace, 'acp-invalidation-peer.mjs');
      await writeAcpInvalidationPeer(acpPeerPath);
      const quote = JSON.stringify;
      const profilePath = join(config, 'host-profiles/fixture/host.profile.toml');
      const winAcpEnv =
        process.platform === 'win32'
          ? `[steps.config.endpoints.launch.environment]\nSYSTEMROOT = { kind = "literal", value = ${quote(process.env.SYSTEMROOT ?? 'C:\\Windows')} }\n`
          : '';
      await writeFile(
        profilePath,
        `format = 1
[[steps]]
kind = "plugin"
id = "provider"
plugin = "rsi.ai.provider.openai-compatible"
[steps.config]
deployment = "fixture"
endpoint = "${modelServer.origin}"
path = "/v1/chat/completions"
allow_image_input = true
credential = { owner = "rsi.ai.provider.openai-compatible", slot = "default" }
[steps.config.language_models.fixture-model]
context_window_tokens = 128000
default_output_reserve_tokens = 4096
max_output_reserve_tokens = 16384

[[steps]]
kind = "patch"
target = "rsi-acp"
[steps.config]
directory = ${quote(join(config, '../../state/rsiversi/acp'))}
[[steps.config.endpoints]]
id = "bench-ext"
enabled = true
cwd = ${quote(workspace)}
sandbox = "danger-full-access"
[steps.config.endpoints.launch]
program = ${quote(process.execPath)}
arguments = [${quote(acpPeerPath)}]
${winAcpEnv}`,
      );
    },
  });

  const browser = await chromium.launch(launchBrowserOptions());
  let failure;
  try {
    const context = await browser.newContext({
      ignoreHTTPSErrors: true,
      locale: 'en',
      viewport: { width: 1440, height: 900 },
    });
    if (ceremonyOnly) {
      await context.addInitScript(instrumentBrowserOperations, true);
    }
    const page = await context.newPage();
    page.setDefaultTimeout(120_000);

    await connectWithLocalLaunch(page, service.launchUrl);
    const workspace = await registerWorkspace(page, service.workspace);

    // Seed 1,000 real settled sessions with body-only search tokens (96-session waves, concurrency <= 6).
    await seedNativeSessionsInPage(
      page,
      workspace.id,
      ftsRows.map(row => ({ id: row.id, prompt: row.prompt })),
      6,
    );

    await page.reload();
    await waitForWorkbench(page);

    const coldSamples = [];
    const warmSamples = [];
    let coldOk = true;
    let warmOk = true;
    let ceremony = null;
    const invariants = {
      post_revocation_invisibility: false,
      external_source_invalidation: false,
      unfinished_index_resumption: false,
    };

    if (ceremonyOnly) {
      const coldTarget = COLD_TARGETS[0];
      const warmTarget = WARM_TARGETS[0];
      await page.locator('[data-action="search-history"]').click();
      const dialog = page.locator('dialog.rsi-history-search');
      const input = dialog.locator('input[role="searchbox"]');
      const submitBtn = dialog.locator('form button');
      await input.waitFor({ state: 'visible' });

      await readBrowserCalls(page);
      await input.fill(coldTarget.token);
      await armNativeSearchTimer(page, `fts-${pad4(coldTarget.sessionNum)}`, `History Session ${pad4(coldTarget.sessionNum)}`, coldTarget.token);
      await submitBtn.click();
      await page.evaluate(() => window.__scaleSampleMs);

      await input.fill(warmTarget.token);
      await armNativeSearchTimer(page, `fts-${pad4(warmTarget.sessionNum)}`, `History Session ${pad4(warmTarget.sessionNum)}`, warmTarget.token);
      await submitBtn.click();
      await page.evaluate(() => window.__scaleSampleMs);
      ceremony = await readBrowserCalls(page);
    } else {
      // Measure search_1000_cold (each round resets the FTS5 index outside timing and indexes all 1,000 sessions fresh).
      for (let r = 0; r < ROUNDS; r++) {
        if (r > 0) await resetNativeHistoryIndex(page, workspace.workspaceKey);
        const target = COLD_TARGETS[r];
        const expectedId = `fts-${pad4(target.sessionNum)}`;
        const expectedTitle = `History Session ${pad4(target.sessionNum)}`;
        await page.locator('[data-action="search-history"]').click();
        const dialog = page.locator('dialog.rsi-history-search');
        const input = dialog.locator('input[role="searchbox"]');
        const submitBtn = dialog.locator('form button');
        await input.waitFor({ state: 'visible' });
        await input.fill(target.token);
        await armNativeSearchTimer(page, expectedId, expectedTitle, target.token);
        await submitBtn.click();
        const ms = await page.evaluate(() => window.__scaleSampleMs);
        const hitCount = await dialog.locator('[data-history="messages"] > div').count();
        const hitText = await dialog.locator('[data-history="messages"]').innerText();
        coldOk &&= hitCount === 1 && (hitText.includes(expectedId) || hitText.includes(expectedTitle)) && hitText.includes(target.token);
        if (r >= WARMUP) coldSamples.push(ms);
        if (r < ROUNDS - 1) {
          await page.keyboard.press('Escape');
          await dialog.waitFor({ state: 'hidden' });
        }
      }

      // Measure search_1000_warm (inside the populated 1,000-session FTS5 cache).
      const dialog = page.locator('dialog.rsi-history-search');
      const input = dialog.locator('input[role="searchbox"]');
      const submitBtn = dialog.locator('form button');
      for (let r = 0; r < ROUNDS; r++) {
        const target = WARM_TARGETS[r];
        const expectedId = `fts-${pad4(target.sessionNum)}`;
        const expectedTitle = `History Session ${pad4(target.sessionNum)}`;
        await input.fill(target.token);
        await armNativeSearchTimer(page, expectedId, expectedTitle, target.token);
        await submitBtn.click();
        const ms = await page.evaluate(() => window.__scaleSampleMs);
        const hitCount = await dialog.locator('[data-history="messages"] > div').count();
        const hitText = await dialog.locator('[data-history="messages"]').innerText();
        warmOk &&= hitCount === 1 && (hitText.includes(expectedId) || hitText.includes(expectedTitle)) && hitText.includes(target.token);
        if (r >= WARMUP) warmSamples.push(ms);
      }
      if (captureScreenshots) {
        await page.screenshot({ path: join(report, 'search-1000.png') });
      }
      await page.keyboard.press('Escape');
      await dialog.waitFor({ state: 'hidden' });

      // Invariant 1: unfinished_index_resumption
      await resetNativeHistoryIndex(page, workspace.workspaceKey);
      const step1 = await rsiApi(page, protocols.history, 'history', 'discover', 2, 'mutation', {
        operation: 'discover',
        scope: { kind: 'accessible_host' },
        after: null,
      });
      assert.equal(step1.status, 200, `resumption step 1 failed: ${step1.rawText}`);
      const p1 = step1.body.progress;
      let sawPartial = p1.pending_sources > 0 && typeof p1.continuation === 'string' && p1.continuation.length > 0;
      let cont = p1.continuation;
      let finalProg = p1;
      for (let step = 0; step < 32 && cont; step++) {
        const nextStep = await rsiApi(page, protocols.history, 'history', 'discover', 2, 'mutation', {
          operation: 'discover',
          scope: { kind: 'accessible_host' },
          after: cont,
        });
        assert.equal(nextStep.status, 200);
        finalProg = nextStep.body.progress;
        cont = finalProg.continuation;
        if (finalProg.discovery_complete && finalProg.pending_sources === 0) break;
      }
      const resumedQuery = await rsiApi(page, protocols.history, 'history', 'query', 2, 'read', {
        operation: 'query',
        scope: { kind: 'accessible_host' },
        query: WARM_TARGETS[5].token,
        after: null,
      });
      invariants.unfinished_index_resumption =
        sawPartial &&
        finalProg.discovery_complete === true &&
        finalProg.pending_sources === 0 &&
        resumedQuery.status === 200 &&
        resumedQuery.body?.matches?.length === 1 &&
        resumedQuery.body.matches[0].scope.conversation.id === `fts-${pad4(WARM_TARGETS[5].sessionNum)}`;

      // Invariant 2: post_revocation_invisibility
      const revokedDir = join(service.workspace, '..', 'revoked-ws');
      await mkdir(revokedDir, { recursive: true });
      const revokedWs = await registerWorkspace(page, revokedDir);
      const revSessionId = 'fts-revoked-001';
      assert.equal(
        (
          await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation', {
            workspace_id: revokedWs.id,
            fresh: revSessionId,
            agent_preset_id: null,
          })
        ).status,
        200,
      );
      await submitSessionPrompt(page, revSessionId, 'REVOKED_SCOPE_SEED');
      await waitUntil(() => isSessionSettled(page, revSessionId), 'settle revoked session', 30_000);
      let revCont = null;
      for (let i = 0; i < 16; i++) {
        const d = await rsiApi(page, protocols.history, 'history', 'discover', 2, 'mutation', {
          operation: 'discover',
          scope: { kind: 'accessible_host' },
          after: revCont,
        });
        assert.equal(d.status, 200);
        revCont = d.body.progress.continuation;
        if (!revCont || (d.body.progress.discovery_complete && d.body.progress.pending_sources === 0)) break;
      }
      const beforeRevoke = await rsiApi(page, protocols.history, 'history', 'query', 2, 'read', {
        operation: 'query',
        scope: { kind: 'accessible_host' },
        query: 'FTS_REVOKED_ONLY_TOKEN_991',
        after: null,
      });
      const delWs = await rsiApi(page, protocols.workspace, 'workspace', 'delete', 6, 'mutation', {
        id: revokedWs.id,
      });
      assert.equal(delWs.status, 200, `workspace/delete failed: ${delWs.rawText}`);
      const afterRevoke = await rsiApi(page, protocols.history, 'history', 'query', 2, 'read', {
        operation: 'query',
        scope: { kind: 'accessible_host' },
        query: 'FTS_REVOKED_ONLY_TOKEN_991',
        after: null,
      });
      invariants.post_revocation_invisibility =
        beforeRevoke.status === 200 &&
        beforeRevoke.body?.matches?.length === 1 &&
        afterRevoke.status === 200 &&
        afterRevoke.body?.matches?.length === 0;

      // Invariant 3: external_source_invalidation (ACP external epoch 1 -> epoch 2 invalidates stale hits)
      const extId = 'ext-inv-001';
      const startedExt = await rsiApi(page, protocols.acp, 'external-conversation', 'start', 1, 'mutation', {
        id: extId,
        endpoint: 'bench-ext',
      });
      assert.equal(startedExt.status, 200, `acp start failed: ${startedExt.rawText}`);
      const sub1 = await rsiApi(page, protocols.acp, 'external-conversation', 'submit', 1, 'mutation', {
        id: extId,
        text: 'emit-epoch-1',
      });
      assert.equal(sub1.status, 200, `acp submit 1 failed: ${sub1.rawText}`);
      await waitUntil(async () => {
        const v = await rsiApi(page, protocols.acp, 'external-conversation', 'view', 1, 'read', { id: extId });
        return v.status === 200 && v.body?.snapshot?.status === 'completed';
      }, 'acp epoch 1 settle', 30_000);
      let extCont = null;
      for (let i = 0; i < 16; i++) {
        const d = await rsiApi(page, protocols.history, 'history', 'discover', 2, 'mutation', {
          operation: 'discover',
          scope: { kind: 'accessible_host' },
          after: extCont,
        });
        assert.equal(d.status, 200);
        extCont = d.body.progress.continuation;
        if (!extCont || (d.body.progress.discovery_complete && d.body.progress.pending_sources === 0)) break;
      }
      const qEpoch1Before = await rsiApi(page, protocols.history, 'history', 'query', 2, 'read', {
        operation: 'query',
        scope: { kind: 'accessible_host' },
        query: 'EXT_EPOCH_1_TOKEN_882',
        after: null,
      });
      const closed1 = await rsiApi(page, protocols.acp, 'external-conversation', 'close', 1, 'mutation', {
        id: extId,
      });
      assert.equal(closed1.status, 200, `acp close before reconnect failed: ${closed1.rawText}`);
      const rec = await rsiApi(page, protocols.acp, 'external-conversation', 'reconnect', 1, 'mutation', {
        id: extId,
        setup: 'load',
      });
      assert.equal(rec.status, 200, `acp reconnect failed: ${rec.rawText}`);
      const sub2 = await rsiApi(page, protocols.acp, 'external-conversation', 'submit', 1, 'mutation', {
        id: extId,
        text: 'emit-epoch-2',
      });
      assert.equal(sub2.status, 200, `acp submit 2 failed: ${sub2.rawText}`);
      await waitUntil(async () => {
        const v = await rsiApi(page, protocols.acp, 'external-conversation', 'view', 1, 'read', { id: extId });
        return v.status === 200 && v.body?.snapshot?.status === 'completed';
      }, 'acp epoch 2 settle', 30_000);
      extCont = null;
      for (let i = 0; i < 16; i++) {
        const d = await rsiApi(page, protocols.history, 'history', 'discover', 2, 'mutation', {
          operation: 'discover',
          scope: { kind: 'accessible_host' },
          after: extCont,
        });
        assert.equal(d.status, 200);
        extCont = d.body.progress.continuation;
        if (!extCont || (d.body.progress.discovery_complete && d.body.progress.pending_sources === 0)) break;
      }
      const qEpoch1After = await rsiApi(page, protocols.history, 'history', 'query', 2, 'read', {
        operation: 'query',
        scope: { kind: 'accessible_host' },
        query: 'EXT_EPOCH_1_TOKEN_882',
        after: null,
      });
      const qEpoch2After = await rsiApi(page, protocols.history, 'history', 'query', 2, 'read', {
        operation: 'query',
        scope: { kind: 'accessible_host' },
        query: 'EXT_EPOCH_2_TOKEN_883',
        after: null,
      });
      await rsiApi(page, protocols.acp, 'external-conversation', 'close', 1, 'mutation', { id: extId });

      invariants.external_source_invalidation =
        qEpoch1Before.status === 200 &&
        qEpoch1Before.body?.matches?.length === 1 &&
        qEpoch1After.status === 200 &&
        qEpoch1After.body?.matches?.length === 0 &&
        qEpoch2After.status === 200 &&
        qEpoch2After.body?.matches?.length === 1;
    }

    await page.close();
    await context.close();
    return await recordPhase('search', { coldSamples, warmSamples, coldOk, warmOk, invariants, ceremony });
  } catch (err) {
    failure = err;
    throw err;
  } finally {
    await finishFixture(
      failure,
      async () => {
        try {
          await browser.close();
        } finally {
          await service.close();
        }
      },
      () => modelServer.close(),
    );
  }
}

/* ---------- Reference Runner (Part 1: 3,000 List, Part 2: 1,000 FTS5) ---------- */

async function dismissReferenceIntro(page) {
  const continueBtn = page.getByRole('button', { name: 'Continue', exact: true });
  await continueBtn.click();
  await page.getByRole('heading', { name: 'Preview Notice', exact: true }).waitFor({ state: 'hidden', timeout: 60_000 });
  const editor = page.locator('[data-composer-input][contenteditable="true"]');
  const onboarding = page.getByRole('heading', { name: 'Get started' });
  await onboarding.or(editor).first().waitFor({ timeout: 30_000 });
  if (await onboarding.isVisible()) {
    await page.getByRole('button', { name: 'Close', exact: true }).click();
    await onboarding.waitFor({ state: 'hidden', timeout: 30_000 });
  }
  await editor.waitFor({ state: 'visible' });
}

async function runReferenceList3000() {
  const listHome = join(home, 'list-3000');
  await mkdir(listHome, { recursive: true });
  const workspace = await configureReferenceWorkspace(listHome, { disableTitleLlm: true });
  const baseTs = 1_700_000_000_000;
  const sessions = Array.from({ length: LIST_COUNT }, (_, idx) => {
    const num = idx + 1;
    const ts = baseTs + num * 1000;
    return {
      id: `conv-${pad5(num)}`,
      title: `Session Corpus ${pad5(num)}`,
      createdAt: ts,
      updatedAt: ts + 50,
      turns: [{ prompt: `Session Corpus ${pad5(num)}`, reply: 'Deterministic seed reply.' }],
    };
  });
  seedReferenceCorpus(listHome, { cwd: workspace, sessions, writeProjectionCache: true });

  const shell = launchShell({
    product,
    home: listHome,
    reference,
    environment: { DEEPSEEK_API_KEY: 'isolated-fixture-secret' },
  });
  const browser = await chromium.launch(launchBrowserOptions());
  let failure;
  try {
    const link = await shell.ticket;
    const context = await browser.newContext({
      ignoreHTTPSErrors: true,
      locale: 'en',
      viewport: { width: 1440, height: 900 },
    });
    if (ceremonyOnly) {
      await context.addInitScript(instrumentBrowserOperations, true);
    }
    const page = await context.newPage();
    page.setDefaultTimeout(120_000);
    await page.goto(link, { waitUntil: 'domcontentloaded' });
    await dismissReferenceIntro(page);

    const newestKey = `session:conv-${pad5(LIST_COUNT)}`;
    const oldestKey = `session:conv-${pad5(1)}`;
    const viewBtn = page.getByRole('button', { name: 'View options', exact: true });
    await viewBtn.waitFor({ state: 'visible' });

    const firstScreenSamples = [];
    const scrollBottomSamples = [];
    let firstScreenOk = true;
    let scrollBottomOk = true;
    let ceremony = null;

    if (ceremonyOnly) {
      await viewBtn.click();
      const flatItem = page.getByRole('menuitem', { name: 'In one list', exact: true });
      await flatItem.waitFor({ state: 'visible' });
      await readBrowserCalls(page);
      await armFlatListTimer(page, 'reference', newestKey, oldestKey);
      await flatItem.click();
      await page.evaluate(() => window.__flatListSample);
      ceremony = await readBrowserCalls(page);
    } else {
      const ensureGroupedWorkspace = async () => {
        const currentCount = await page.locator('[data-row-key^="session:"]').count();
        if (currentCount > 50) {
          await viewBtn.click();
          const wsItem = page.getByRole('menuitem', { name: 'WorkSpace', exact: true });
          await wsItem.waitFor({ state: 'visible' });
          await wsItem.click();
          await page.waitForFunction(() => document.querySelectorAll('[data-row-key^="session:"]').length < 50);
        }
        await page.evaluate(() => {
          const outer = document.querySelector('[data-sidebar-scrollport]');
          if (outer) outer.scrollTop = 0;
        });
      };

      for (let r = 0; r < ROUNDS; r++) {
        await ensureGroupedWorkspace();
        await viewBtn.click();
        const flatItem = page.getByRole('menuitem', { name: 'In one list', exact: true });
        await flatItem.waitFor({ state: 'visible' });
        await armFlatListTimer(page, 'reference', newestKey);
        await flatItem.click();
        const {ms} = await page.evaluate(() => window.__flatListSample);
        const mounted = await page.locator('[data-row-key^="session:"]').count();
        const hasBoundaries =
          (await page.locator(`[data-row-key="${newestKey}"]`).count()) === 1 &&
          (await page.locator(`[data-row-key="${oldestKey}"]`).count()) === 1;
        firstScreenOk &&= mounted >= LIST_COUNT && hasBoundaries;
        if (r >= WARMUP) firstScreenSamples.push(ms);
      }

      // Measure list_3000_scroll_bottom (grouped WorkSpace -> flat view switch + unlocked 24-step progressive scroll to oldest).
      for (let r = 0; r < ROUNDS; r++) {
        await ensureGroupedWorkspace();
        await viewBtn.click();
        const flatItem = page.getByRole('menuitem', { name: 'In one list', exact: true });
        await flatItem.waitFor({ state: 'visible' });
        await armFlatListTimer(page, 'reference', newestKey, oldestKey);
        await flatItem.click();
        const stepRes = await page.evaluate(() => window.__flatListSample);
        scrollBottomOk &&= stepRes.ok && stepRes.mounted >= LIST_COUNT;
        if (r >= WARMUP) scrollBottomSamples.push(stepRes.ms);
      }
      if (captureScreenshots) {
        await page.screenshot({ path: join(report, 'list-3000.png') });
      }
      const ordered = await verifyFlatListOrder(page, product, LIST_COUNT);
      firstScreenOk &&= ordered;
      scrollBottomOk &&= ordered;
    }

    await page.close();
    return await recordPhase('list', { firstScreenSamples, scrollBottomSamples, firstScreenOk, scrollBottomOk, ceremony });
  } catch (err) {
    failure = err;
    throw err;
  } finally {
    await finishFixture(
      failure,
      () => browser.close(),
      () => shell.close(),
    );
  }
}

async function runReferenceFts1000(ftsRows) {
  const ftsHome = join(home, 'fts-1000');
  await mkdir(ftsHome, { recursive: true });
  const dbPath = join(ftsHome, 'session-query.sqlite');
  const workspace = await configureReferenceWorkspace(ftsHome, {
    enableHistorySearch: true,
    sessionQueryDbPath: dbPath,
  });
  const baseTs = 1_700_000_000_000;
  seedReferenceCorpus(ftsHome, {
    cwd: workspace,
    sessions: ftsRows.map(row => ({
      id: row.id,
      title: row.title,
      createdAt: baseTs + row.index * 1000,
      updatedAt: baseTs + row.index * 1000 + 50,
      turns: [{ prompt: row.prompt, reply: row.reply }],
    })),
    writeProjectionCache: true,
  });

  const coldSamples = [];
  const warmSamples = [];
  let coldOk = true;
  let warmOk = true;
  let ceremony = null;

  const browser = await chromium.launch(launchBrowserOptions());
  let activeShell = null;
  let failure;
  try {
    const startFreshRef = async () => {
      if (activeShell) {
        await activeShell.close();
        activeShell = null;
      }
      for (const suffix of ['', '-wal', '-shm']) {
        await rm(dbPath + suffix, { force: true });
      }
      activeShell = launchShell({
        product,
        home: ftsHome,
        reference,
        environment: { DEEPSEEK_API_KEY: 'isolated-fixture-secret' },
      });
      const link = await activeShell.ticket;
      const context = await browser.newContext({
        ignoreHTTPSErrors: true,
        locale: 'en',
        viewport: { width: 1440, height: 900 },
      });
      if (ceremonyOnly) {
        await context.addInitScript(instrumentBrowserOperations, true);
      }
      const page = await context.newPage();
      page.setDefaultTimeout(120_000);
      await page.goto(link, { waitUntil: 'domcontentloaded' });
      await dismissReferenceIntro(page);
      const searchBtn = page.getByRole('button', { name: 'Search sessions', exact: true });
      await searchBtn.waitFor({ state: 'visible' });
      await searchBtn.click();
      const input = page.getByPlaceholder('Search session', { exact: false });
      await input.waitFor({ state: 'visible' });
      return { context, page, input };
    };

    if (ceremonyOnly) {
      const { context, page, input } = await startFreshRef();
      const coldTarget = COLD_TARGETS[0];
      const warmTarget = WARM_TARGETS[0];
      await readBrowserCalls(page);
      await armReferenceSearchTimer(page, `History Session ${pad4(coldTarget.sessionNum)}`, coldTarget.token);
      await input.fill(coldTarget.token);
      await page.evaluate(() => window.__scaleSampleMs);

      await armReferenceSearchTimer(page, `History Session ${pad4(warmTarget.sessionNum)}`, warmTarget.token);
      await input.fill(warmTarget.token);
      await page.evaluate(() => window.__scaleSampleMs);
      ceremony = await readBrowserCalls(page);
      await context.close();
    } else {
      let lastContext;
      let lastPage;
      let lastInput;
      for (let r = 0; r < ROUNDS; r++) {
        if (lastContext) await lastContext.close();
        const { context, page, input } = await startFreshRef();
        lastContext = context;
        lastPage = page;
        lastInput = input;
        const target = COLD_TARGETS[r];
        const expectedTitle = `History Session ${pad4(target.sessionNum)}`;
        await armReferenceSearchTimer(page, expectedTitle, target.token);
        await input.fill(target.token);
        const ms = await page.evaluate(() => window.__scaleSampleMs);
        const items = page.locator('[data-sidebar-list-area] [role="tree"][aria-label="Search results"] [role="treeitem"]');
        const hitCount = await items.count();
        const hitText = hitCount ? await items.first().innerText() : '';
        coldOk &&= hitCount === 1 && hitText.includes(expectedTitle) && hitText.includes(target.token);
        if (r >= WARMUP) coldSamples.push(ms);
      }

      // Warm FTS5 searches on the already-indexed session-query.sqlite DB.
      for (let r = 0; r < ROUNDS; r++) {
        const target = WARM_TARGETS[r];
        const expectedTitle = `History Session ${pad4(target.sessionNum)}`;
        await lastInput.fill('');
        await lastPage.waitForTimeout(30);
        await armReferenceSearchTimer(lastPage, expectedTitle, target.token);
        await lastInput.fill(target.token);
        const ms = await lastPage.evaluate(() => window.__scaleSampleMs);
        const items = lastPage.locator('[data-sidebar-list-area] [role="tree"][aria-label="Search results"] [role="treeitem"]');
        const hitCount = await items.count();
        const hitText = hitCount ? await items.first().innerText() : '';
        warmOk &&= hitCount === 1 && hitText.includes(expectedTitle) && hitText.includes(target.token);
        if (r >= WARMUP) warmSamples.push(ms);
      }
      if (captureScreenshots) {
        await lastPage.screenshot({ path: join(report, 'search-1000.png') });
      }
      await lastContext.close();
    }

    return await recordPhase('search', { coldSamples, warmSamples, coldOk, warmOk, ceremony });
  } catch (err) {
    failure = err;
    throw err;
  } finally {
    await finishFixture(
      failure,
      () => browser.close(),
      () => (activeShell ? activeShell.close() : Promise.resolve()),
    );
  }
}

/* ---------- Entrypoint ---------- */

const native = product === 'native';
const list = await (native ? runNativeList3000() : runReferenceList3000());
const ftsRows = buildFtsBodyMap();
const search = await (native ? runNativeFts1000(ftsRows) : runReferenceFts1000(ftsRows));
const output = ceremonyOnly ? {
  product,
  browser_calls: { lifecycle_8: { list_3000: list.ceremony, search_1000: search.ceremony } },
} : {
  product,
  list_sessions: LIST_COUNT,
  fts_sessions: FTS_COUNT,
  samples_ms: {
    list_3000_first_screen: list.firstScreenSamples,
    list_3000_scroll_bottom: list.scrollBottomSamples,
    search_1000_cold: search.coldSamples,
    search_1000_warm: search.warmSamples,
  },
  work_equivalent: {
    list_3000_first_screen: list.firstScreenOk,
    list_3000_scroll_bottom: list.scrollBottomOk,
    search_1000_cold: search.coldOk,
    search_1000_warm: search.warmOk,
  },
  ...(native ? { search_invariants: search.invariants } : {}),
};

const outFile = join(report, ceremonyOnly ? 'ceremony.json' : 'result.json');
await writeFile(outFile, JSON.stringify(output, null, 2) + '\n', 'utf8');
