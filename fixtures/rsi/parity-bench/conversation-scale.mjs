import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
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
import { instrumentBrowserOperations, readBrowserCalls } from './browser-operations.mjs';
import { matchesStreamContent } from './stream-content.mjs';
import { fillReferenceSeed } from './idle-workbench.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const ceremonyOnly = process.argv.includes('--ceremony');
const captureScreenshots = process.argv.includes('--screenshots');

const FOLD_TURNS = 200;
const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;

/* ---------- Deterministic 200-Turn (>= 500k) & 100k Stream Corpus ---------- */

function pad3(n) {
  return String(n).padStart(3, '0');
}

function build200TurnCorpus() {
  const turns = [];
  let totalChars = 0;
  for (let i = 1; i <= FOLD_TURNS; i++) {
    const tag = pad3(i);
    const boundary =
      i === 1 ? ' FOLD_TURN_001_BOUNDARY' : i === FOLD_TURNS ? ' FOLD_TURN_200_BOUNDARY' : '';
    const prompt = `FOLD_SEED_TURN_${tag}: Evaluate deterministic pipeline stage ${tag} across worker shard ${i % 16}.${boundary}`;
    const stepReasoning =
      `Step 1 reasoning for turn ${tag}: inspecting shard ${i % 16} state, verifying ring buffer watermark ` +
      `and comparing latency counters against baseline budget threshold ${100 + i}ms.\n` +
      `Checking deterministic invariant hash=${(i * 2654435761) >>> 0} before summarizing output.`;
    const reasoning =
      `Turn ${tag} synthesis reasoning: confirmed stage ${tag} invariants across all partitions.\n` +
      `All ${4 + (i % 5)} checkpoint segments match expected schema without drift. ` +
      `Preparing concise structured Markdown report with code evidence for turn ${tag}.`;
    const bodyLines = [
      `### Stage ${tag} Verification Summary${boundary}`,
      '',
      `Subsystem **partition-${tag}** completed deterministic audit across \`shard-${i % 16}\` with zero checksum anomalies.`,
      '',
      `- Throughput window: \`${1200 + i * 7} ops/s\` across ${8 + (i % 4)} workers`,
      `- Memory envelope: \`${42 + (i % 19)} MiB\` resident, zero leak growth`,
      `- Integrity proof: \`crc32_${tag}_${(i * 31337) % 99991}\``,
      '',
      '```ts',
      `export function verifyStage_${tag}(input: number): { ok: boolean; score: number } {`,
      `  const normalized = Math.max(0, input + ${i * 3});`,
      `  const weight = ${(i % 11) + 1} * 17;`,
      `  const score = (normalized * weight) % 10007;`,
      `  return { ok: score >= 0, score };`,
      '}',
      '```',
      '',
      `Detailed telemetry paragraph A (${tag}): ` +
        'Deterministic replay confirmed bounded allocations, stable frame pacing, zero stale handles, and clean cancellation boundaries across every subsystem stage. '.repeat(5),
      '',
      `Detailed telemetry paragraph B (${tag}): ` +
        'All persisted records verified cleanly under strict schema validation with zero extraneous serialization overhead or lock contention during steady-state execution. '.repeat(4),
    ];
    const reply = bodyLines.join('\n');
    const toolOutput = `stage_${tag}_ok lines=${40 + i} checksum=${(i * 7919) % 65521}`;
    totalChars += prompt.length + stepReasoning.length + reasoning.length + reply.length + toolOutput.length;
    turns.push({
      index: i,
      prompt,
      stepReasoning,
      reasoning,
      reply,
      toolName: 'read_file',
      toolArgs: JSON.stringify({ path: `src/stage_${tag}.ts` }),
      toolOutput,
    });
  }
  assert(totalChars >= 500_000, `200-turn corpus must be >= 500k chars, got ${totalChars}`);
  return { turns, totalChars };
}

function build100kStreamPayload(roundIdx) {
  const begin = `## Stream 100k Report — STREAM_100K_BEGIN_ROUND_${roundIdx}\n\n`;
  const end = `\n\n**Completed:** STREAM_100K_SENTINEL_ROUND_${roundIdx}`;
  const targetLen = 100_000;
  const parts = [begin];
  let len = begin.length;
  let section = 0;
  while (len + end.length < targetLen) {
    let block;
    if (section === 5) {
      block =
        `\n\`\`\`ts\nexport const STREAM_100K_CODE_ROUND_${roundIdx} = ${section};\n` +
        `export function verifyStream_${roundIdx}(n: number): number { return n * 2 + ${roundIdx}; }\n\`\`\`\n\n`;
    } else if (section % 12 === 0) {
      block = `\n### Segment ${String(section).padStart(3, '0')} Telemetry\n\n`;
    } else if (section % 4 === 0) {
      block = `- Metric item ${section}: deterministic delta stream chunk verifying incremental rendering throughput and markdown fidelity.\n`;
    } else {
      block =
        `Paragraph ${String(section).padStart(3, '0')}: deterministic streaming output verifies O(N) markdown block appending, ` +
        `bounded frame coalescing, and accurate text settlement without quadratic re-parsing or dropped characters.\n\n`;
    }
    const remaining = targetLen - end.length - len;
    if (block.length > remaining) {
      block = 'x'.repeat(remaining);
    }
    parts.push(block);
    len += block.length;
    section++;
  }
  parts.push(end);
  const fullText = parts.join('');
  assert.equal(fullText.length, targetLen, `expected exact 100,000-char payload, got ${fullText.length}`);
  const chunks = [];
  for (let off = 0; off < fullText.length; off += 400) {
    chunks.push(fullText.slice(off, off + 400));
  }
  assert.equal(chunks.length, 250);
  return {
    fullText,
    chunks,
    endMarker: `STREAM_100K_SENTINEL_ROUND_${roundIdx}`,
  };
}

/* ---------- Dual-Protocol Local Loopback SSE Server (TCP_NODELAY) ---------- */

async function startScaleModelServer(turnsByPrompt, streamPayloads) {
  const sockets = new Set();
  let requestCount = 0;

  function extractPromptText(messages) {
    if (!Array.isArray(messages) || !messages.length) return '';
    const prevAssistant = messages.findLastIndex(m => m?.role === 'assistant' && !m?.tool_calls?.length);
    const out = [];
    for (let i = prevAssistant + 1; i < messages.length; i++) {
      const msg = messages[i];
      if (msg?.role !== 'user') continue;
      if (typeof msg.content === 'string') out.push(msg.content);
      else if (Array.isArray(msg.content)) {
        for (const p of msg.content) {
          if (typeof p?.text === 'string') out.push(p.text);
        }
      }
    }
    return out.join('\n');
  }

  const server = createServer(async (req, res) => {
    try {
      const bufs = [];
      for await (const chunk of req) bufs.push(chunk);
      const body = JSON.parse(Buffer.concat(bufs).toString('utf8'));
      const prompt = extractPromptText(body.messages);
      requestCount++;

      const streamMatch = /STREAM_100K_ROUND_(\d+)/.exec(prompt);
      const foldMatch = /FOLD_SEED_TURN_(\d{3})/.exec(prompt);

      if (req.method === 'POST' && req.url === '/v1/chat/completions') {
        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache',
        });
        if (streamMatch) {
          const payload = streamPayloads[Number(streamMatch[1])];
          assert(payload, `missing 100k payload for round ${streamMatch[1]}`);
          for (let i = 0; i < payload.chunks.length; i++) {
            const delta = i === 0 ? { role: 'assistant', content: payload.chunks[i] } : { content: payload.chunks[i] };
            res.write(`data: ${JSON.stringify({ choices: [{ delta, finish_reason: null }] })}\n\n`);
          }
          res.end(
            `data: ${JSON.stringify({
              choices: [{ delta: {}, finish_reason: 'stop' }],
              usage: { prompt_tokens: 32, completion_tokens: 25000 },
            })}\n\ndata: [DONE]\n\n`,
          );
          return;
        }
        if (foldMatch) {
          const turn = turnsByPrompt.get(Number(foldMatch[1]));
          assert(turn, `missing fold turn ${foldMatch[1]}`);
          res.write(
            `data: ${JSON.stringify({
              choices: [{ delta: { role: 'assistant', reasoning_content: turn.reasoning }, finish_reason: null }],
            })}\n\n`,
          );
          res.write(
            `data: ${JSON.stringify({
              choices: [{ delta: { content: turn.reply }, finish_reason: null }],
            })}\n\n`,
          );
          res.end(
            `data: ${JSON.stringify({
              choices: [{ delta: {}, finish_reason: 'stop' }],
              usage: { prompt_tokens: 40, completion_tokens: 600 },
            })}\n\ndata: [DONE]\n\n`,
          );
          return;
        }
        res.write(
          `data: ${JSON.stringify({
            choices: [{ delta: { role: 'assistant', content: `Ack: ${prompt.slice(0, 64)}` }, finish_reason: null }],
          })}\n\n`,
        );
        res.end(
          `data: ${JSON.stringify({
            choices: [{ delta: {}, finish_reason: 'stop' }],
            usage: { prompt_tokens: 10, completion_tokens: 12 },
          })}\n\ndata: [DONE]\n\n`,
        );
        return;
      }

      if (req.method === 'POST' && req.url.endsWith('/messages')) {
        res.writeHead(200, {
          'content-type': 'text/event-stream; charset=utf-8',
          'cache-control': 'no-cache',
        });
        const send = event => res.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
        send({
          type: 'message_start',
          message: {
            id: `msg-scale-${requestCount}`,
            type: 'message',
            role: 'assistant',
            model: body.model || 'deepseek-chat',
            content: [],
            usage: { input_tokens: 32, output_tokens: 0 },
          },
        });
        send({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
        if (streamMatch) {
          const payload = streamPayloads[Number(streamMatch[1])];
          assert(payload, `missing 100k payload for round ${streamMatch[1]}`);
          for (const chunk of payload.chunks) {
            send({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: chunk } });
          }
        } else {
          send({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: `Ack: ${prompt.slice(0, 64)}` } });
        }
        send({ type: 'content_block_stop', index: 0 });
        send({
          type: 'message_delta',
          delta: { stop_reason: 'end_turn', stop_sequence: null },
          usage: { output_tokens: 25000 },
        });
        send({ type: 'message_stop' });
        res.end();
        return;
      }

      res.writeHead(404).end();
    } catch {
      if (!res.headersSent) res.writeHead(400);
      res.end();
    }
  });

  server.on('connection', socket => {
    socket.setNoDelay(true);
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    origin: `http://127.0.0.1:${server.address().port}`,
    get requests() {
      return requestCount;
    },
    async close() {
      const closed = new Promise(resolve => server.close(resolve));
      for (const s of sockets) s.destroy();
      await closed;
    },
  };
}

/* ---------- In-Browser Hit-Testable Timing Helper ---------- */

async function armClickTimer(page, kind, arg) {
  await page.evaluate(
    ({ kind, arg }) => {
      window.__scaleSampleMs = new Promise((resolve, reject) => {
        const onClick = () => {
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

          const findVisibleHitTestable = (selector, scrollerSelector) => {
            const sc = scrollerSelector ? document.querySelector(scrollerSelector) : null;
            const scRect = sc ? sc.getBoundingClientRect() : { top: 0, bottom: innerHeight, left: 0, right: innerWidth };
            const els = document.querySelectorAll(selector);
            for (const el of els) {
              if (!el || !el.isConnected) continue;
              const rect = el.getBoundingClientRect();
              if (rect.width <= 0 || rect.height <= 0) continue;
              const top = Math.max(rect.top, scRect.top, 0);
              const bottom = Math.min(rect.bottom, scRect.bottom, innerHeight);
              const left = Math.max(rect.left, scRect.left, 0);
              const right = Math.min(rect.right, scRect.right, innerWidth);
              if (bottom - top < 2 || right - left < 2) continue;
              const hit = document.elementFromPoint(left + Math.min(48, (right - left) / 2), (top + bottom) / 2);
              if (hit && (el.contains(hit) || hit.contains(el))) return true;
            }
            return false;
          };

          const hasVisibleRect = (selector, scrollerSelector) => {
            const sc = scrollerSelector ? document.querySelector(scrollerSelector) : null;
            const scRect = sc ? sc.getBoundingClientRect() : { top: 0, bottom: innerHeight, left: 0, right: innerWidth };
            for (const el of document.querySelectorAll(selector)) {
              if (!el || !el.isConnected) continue;
              const rect = el.getBoundingClientRect();
              if (rect.width <= 0 || rect.height <= 0) continue;
              if (rect.bottom > scRect.top && rect.top < scRect.bottom) return true;
            }
            return false;
          };

          const checkReady = () => {
            if (done) return true;
            let ready = false;
            if (kind === 'native-fold') {
              const btn = document.querySelector(`.rsi-fold-mode-btn[data-fold-mode="${arg}"][aria-pressed="true"]`);
              if (btn) {
                if (arg === 'compact') {
                  const previews = document.querySelectorAll('.rsi-turn-fold-preview').length;
                  const openDetails = document.querySelectorAll('details.rsi-reasoning').length;
                  ready = previews === 0 && openDetails === 0 && findVisibleHitTestable('.rsi-turn-fold-toggle', '.rsi-transcript');
                } else if (arg === 'standard') {
                  ready = findVisibleHitTestable('.rsi-turn-fold-preview', '.rsi-transcript');
                } else if (arg === 'verbose') {
                  const folds = document.querySelectorAll('.rsi-turn-fold').length;
                  ready = folds === 0 && findVisibleHitTestable('details.rsi-reasoning[open]', '.rsi-transcript');
                }
              }
            } else if (kind === 'ref-fold') {
              const dialog = document.querySelector('[role="dialog"][data-shortcut-modal="settings"]')
                || document.querySelector('[role="dialog"]');
              const titleEl = dialog
                ? Array.from(dialog.querySelectorAll('div')).find(
                    el => el.children.length === 0 && (el.textContent || '').trim() === 'Work details',
                  )
                : null;
              const trigger = titleEl?.parentElement?.parentElement?.querySelector('button[aria-haspopup="menu"]') ?? null;
              const targetLabel = arg[0].toUpperCase() + arg.slice(1);
              if (trigger && (trigger.textContent || '').trim() === targetLabel) {
                if (arg === 'compact') {
                  const collapsibleTurn = document.querySelectorAll('button[data-turn-process]:not([disabled])').length;
                  const hiddenMembers = document.querySelectorAll('[data-turn-process-hidden][hidden]').length;
                  const hiddenGroups = document.querySelectorAll('[data-step-process][hidden]').length;
                  const thinkPreview = document.querySelectorAll('[data-variant="think"][data-preview]').length;
                  ready = collapsibleTurn >= 199 && hiddenMembers >= 199 && hiddenGroups >= 199 && thinkPreview === 0
                    && hasVisibleRect('button[data-turn-process]:not([disabled])', '[data-conversation-scroll]');
                } else if (arg === 'standard') {
                  const collapsibleTurn = document.querySelectorAll('button[data-turn-process]:not([disabled])').length;
                  const hiddenMembers = document.querySelectorAll('[data-turn-process-hidden][hidden]').length;
                  const hiddenGroups = document.querySelectorAll('[data-step-process][hidden]').length;
                  const thinkPreview = document.querySelectorAll('[data-variant="think"][data-preview]').length;
                  ready = collapsibleTurn >= 199 && hiddenMembers >= 199 && hiddenGroups >= 199 && thinkPreview >= 199
                    && hasVisibleRect('button[data-turn-process]:not([disabled])', '[data-conversation-scroll]');
                } else if (arg === 'verbose') {
                  const collapsibleTurn = document.querySelectorAll('button[data-turn-process]:not([disabled])').length;
                  const disabledTurn = document.querySelectorAll('button[data-turn-process][disabled]').length;
                  const hiddenMembers = document.querySelectorAll('[data-turn-process-hidden]').length;
                  let hasLaidOutReasoning = false;
                  for (const el of document.querySelectorAll('[data-chat-group-part="reasoning"]:not([hidden])')) {
                    const r = el.getBoundingClientRect();
                    if (r.width > 0 && r.height > 0) {
                      hasLaidOutReasoning = true;
                      break;
                    }
                  }
                  ready = collapsibleTurn === 0 && disabledTurn >= 199 && hiddenMembers === 0 && hasLaidOutReasoning;
                }
              }
            } else if (kind === 'native-stream') {
              const stopBtn = document.querySelector('[data-action="stop-turn"]');
              const stopped = !stopBtn || stopBtn.hidden || stopBtn.offsetParent === null;
              if (stopped) {
                const assistants = document.querySelectorAll('.rsi-entry-assistant .rsi-entry-body');
                const last = assistants[assistants.length - 1];
                if (last && (last.textContent || '').includes(arg)) {
                  const rect = last.getBoundingClientRect();
                  ready = rect.width > 0 && rect.height > 0;
                }
              }
            } else if (kind === 'ref-stream') {
              const stopBtn = Array.from(document.querySelectorAll('button')).find(
                b => (b.getAttribute('aria-label') || b.textContent || '').trim() === 'Stop generating',
              );
              const streamingEls = document.querySelectorAll('[data-chat-flow] [data-streaming]').length;
              if (!stopBtn && streamingEls === 0) {
                const steps = document.querySelectorAll('[data-chat-flow-kind="assistant-step"]');
                const last = steps[steps.length - 1];
                if (last && (last.textContent || '').includes(arg)) {
                  const rect = last.getBoundingClientRect();
                  ready = rect.width > 0 && rect.height > 0;
                }
              }
            }

            if (ready) {
              finish();
              return true;
            }
            if (performance.now() >= deadline) {
              done = true;
              if (observer) observer.disconnect();
              if (rafId) cancelAnimationFrame(rafId);
              const assistants = document.querySelectorAll('.rsi-entry-assistant .rsi-entry-body');
              const lastA = assistants[assistants.length - 1];
              const stopEl = document.querySelector('[data-action="stop-turn"]');
              const errEl = document.querySelector('.rsi-error-banner');
              const diag = {
                folds: document.querySelectorAll('.rsi-turn-fold').length,
                previews: document.querySelectorAll('.rsi-turn-fold-preview').length,
                details: document.querySelectorAll('details.rsi-reasoning').length,
                openDetails: document.querySelectorAll('details.rsi-reasoning[open]').length,
                assistantCount: assistants.length,
                lastAssistantLen: lastA ? (lastA.textContent || '').length : 0,
                lastAssistantTail: lastA ? (lastA.textContent || '').slice(-120) : '',
                stopHidden: !stopEl || stopEl.hidden || stopEl.offsetParent === null,
                errorText: errEl && !errEl.hidden ? (errEl.textContent || '').slice(0, 200) : '',
                refTurnProcess: document.querySelectorAll('button[data-turn-process]').length,
                refExpanded: document.querySelectorAll('[data-group-expanded-mode]').length,
              };
              reject(new Error(`Timed out waiting for ${kind} (${arg}): ${JSON.stringify(diag)}`));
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
          observer.observe(document.body, {
            subtree: true,
            childList: true,
            characterData: true,
            attributes: true,
          });
          queueMicrotask(() => {
            if (!checkReady()) rafId = requestAnimationFrame(poll);
          });
        };
        document.addEventListener('click', onClick, { capture: true, once: true });
      });
    },
    { kind, arg },
  );
}

/* ---------- Native Runner ---------- */

async function runNative(corpus, streamPayloads) {
  const turnsByNum = new Map(corpus.turns.map(t => [t.index, t]));
  const modelServer = await startScaleModelServer(turnsByNum, streamPayloads);
  const service = await startService({
    binary,
    assets,
    report,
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
context_window_tokens = 2000000
default_output_reserve_tokens = 32768
max_output_reserve_tokens = 65536
[steps.config.reasoning_efforts.fixture-model]
supported = ["low", "high"]
default = "low"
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
    await page.reload();
    await waitForWorkbench(page);

    // Seed deterministic 200-turn (>= 500k) session via Native session API.
    const foldSessionId = 'conv-fold-200';
    const created = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation', {
      workspace_id: workspace.id,
      fresh: foldSessionId,
      agent_preset_id: null,
    });
    assert.equal(created.status, 200, `failed creating fold session: ${created.rawText}`);

    // Seed all 200 distinct turns sequentially inside a single CDP evaluate call, waiting on each
    // turn's exact message_id claim and matching turn_terminal fact so adjacent prompts never merge.
    await page.evaluate(
      async ({ sessionId, prompts, apiProto, sessionProto }) => {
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

        const seenTerminals = new Set();
        for (let i = 0; i < prompts.length; i++) {
          const msgId = `msg_fold_seed_${i + 1}`;
          await callSession('submit', 8, 'mutation', {
            target: sessionId,
            input: {
              origin: 'user',
              delivery: 'next_turn',
              message_id: msgId,
              content: [{ kind: 'text', text: prompts[i] }],
              model: null,
              reasoning_effort: null,
              sandbox: null,
            },
          });
          const deadline = performance.now() + 30_000;
          let settled = false;
          while (performance.now() < deadline) {
            const hist = await callSession('history', 10, 'read', {
              target: sessionId,
              input: { before: null, limit: 16 },
            });
            const facts = Array.isArray(hist?.body?.facts) ? hist.body.facts : [];
            let newTerminal = null;
            for (const f of facts) {
              const t = f?.type ?? f?.body?.type;
              const turnId = f?.turn_id ?? f?.body?.turn_id;
              if (t === 'turn_terminal' && turnId && !seenTerminals.has(turnId)) {
                newTerminal = turnId;
                break;
              }
            }
            if (newTerminal) {
              seenTerminals.add(newTerminal);
              settled = true;
              break;
            }
            await new Promise(r => setTimeout(r, 6));
          }
          if (!settled) {
            throw new Error(`Timed out settling fold turn ${i + 1} (${msgId})`);
          }
        }
      },
      {
        sessionId: foldSessionId,
        prompts: corpus.turns.map(t => t.prompt),
        apiProto: protocols.api,
        sessionProto: protocols.session,
      },
    );

    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-session-id="${foldSessionId}"]`).click();
    await page.locator('.rsi-entry-assistant').last().waitFor({ state: 'visible' });

    // Load all 200 turns into client state outside timing.
    for (let guard = 0; guard < 80; guard++) {
      const earlierBtn = page.locator('[data-action="earlier-history"]');
      if (await earlierBtn.isHidden()) break;
      const prevTurns = Number(await page.locator('.rsi-turn-rail').getAttribute('data-turn-count').catch(() => '0'));
      await earlierBtn.click();
      await page.waitForFunction(
        prev => {
          const b = document.querySelector('[data-action="earlier-history"]');
          const rail = document.querySelector('.rsi-turn-rail');
          const cur = Number(rail?.getAttribute('data-turn-count') || '0');
          return !b || b.hidden || (!b.disabled && b.getAttribute('aria-disabled') !== 'true' && cur > prev);
        },
        prevTurns,
        { timeout: 30_000 },
      );
    }
    assert.equal(await page.locator('[data-action="earlier-history"]').isHidden(), true, 'all 200 turns must be loaded');

    // Verify Turn 1 & Turn 200 boundaries are loaded in the 200-turn transcript.
    const turnCount = Number(await page.locator('.rsi-turn-rail').getAttribute('data-turn-count'));
    assert.equal(turnCount, FOLD_TURNS, `expected ${FOLD_TURNS} native turns, got ${turnCount}`);
    await page.evaluate(() => {
      const sc = document.querySelector('.rsi-transcript');
      if (sc) sc.scrollTop = 0;
    });
    await page.locator('.rsi-transcript').filter({ hasText: 'FOLD_TURN_001_BOUNDARY' }).waitFor({ state: 'visible' });
    await page.evaluate(() => {
      const sc = document.querySelector('.rsi-transcript');
      if (sc) sc.scrollTop = sc.scrollHeight;
    });
    await page.locator('.rsi-transcript').filter({ hasText: 'FOLD_TURN_200_BOUNDARY' }).waitFor({ state: 'visible' });
    // Anchor viewport to Turn 1 (scrollTop = 0) so Turn 1's fold row & reasoning disclosure sit in the upper viewport across all 3 modes.
    await page.evaluate(() => {
      const sc = document.querySelector('.rsi-transcript');
      if (sc) {
        sc.scrollTop = 0;
        sc.dispatchEvent(new Event('scroll'));
      }
    });
    await page.locator('.rsi-transcript').filter({ hasText: 'FOLD_TURN_001_BOUNDARY' }).waitFor({ state: 'visible' });

    // Open SessionPanel so Compact | Standard | Verbose controls are mounted & visible.
    const panelToggle = page.locator('[data-action="toggle-session-panel"]');
    if (await panelToggle.getAttribute('aria-expanded') !== 'true') await panelToggle.click();
    await page.locator('.rsi-fold-mode-btn[data-fold-mode="standard"]').waitFor({ state: 'visible' });
    await page.locator('.rsi-fold-mode-btn[data-fold-mode="standard"]').click();
    await page.locator('.rsi-turn-fold-preview').first().waitFor({ state: 'visible' });

    const samples = { fold_compact: [], fold_standard: [], fold_verbose: [], stream_100k: [] };
    const workEq = { fold_compact: false, fold_standard: false, fold_verbose: false, stream_100k: false };
    let lifecycle4Ceremony = null;

    const settleNativeFrames = async () => {
      await page.evaluate(async () => {
        const sc = document.querySelector('.rsi-transcript');
        if (sc) {
          sc.scrollTop = 0;
          sc.dispatchEvent(new Event('scroll'));
        }
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      });
    };

    if (ceremonyOnly) {
      await settleNativeFrames();
      await readBrowserCalls(page);
      for (const mode of ['verbose', 'standard', 'compact']) {
        await armClickTimer(page, 'native-fold', mode);
        await page.locator(`.rsi-fold-mode-btn[data-fold-mode="${mode}"]`).click();
        await page.evaluate(() => window.__scaleSampleMs);
      }
      lifecycle4Ceremony = await readBrowserCalls(page);
    } else {
      let compactOk = true;
      let standardOk = true;
      let verboseOk = true;
      for (let r = 0; r < ROUNDS; r++) {
        // 1. standard -> verbose (unfold all 200 turns)
        await armClickTimer(page, 'native-fold', 'verbose');
        await page.locator('.rsi-fold-mode-btn[data-fold-mode="verbose"]').click();
        const tVerbose = await page.evaluate(() => window.__scaleSampleMs);
        verboseOk &&= (await page.locator('.rsi-turn-fold').count()) === 0
          && (await page.locator('details.rsi-reasoning[open]').count()) > 0;
        await settleNativeFrames();

        // 2. verbose -> standard (fold all 200 turns into Standard with previews)
        await armClickTimer(page, 'native-fold', 'standard');
        await page.locator('.rsi-fold-mode-btn[data-fold-mode="standard"]').click();
        const tStandard = await page.evaluate(() => window.__scaleSampleMs);
        standardOk &&= (await page.locator('.rsi-turn-fold-preview').count()) > 0;

        // Untimed setup: restore verbose + settle 2 frames before measuring verbose -> compact.
        await page.locator('.rsi-fold-mode-btn[data-fold-mode="verbose"]').click();
        await page.locator('details.rsi-reasoning[open]').first().waitFor({ state: 'visible' });
        await settleNativeFrames();

        // 3. verbose -> compact (fold all 200 turns into Compact)
        await armClickTimer(page, 'native-fold', 'compact');
        await page.locator('.rsi-fold-mode-btn[data-fold-mode="compact"]').click();
        const tCompact = await page.evaluate(() => window.__scaleSampleMs);
        compactOk &&= (await page.locator('.rsi-turn-fold-preview').count()) === 0
          && (await page.locator('details.rsi-reasoning').count()) === 0
          && (await page.locator('.rsi-turn-fold-toggle').count()) > 0;

        // Untimed reset to standard + settle 2 frames before next cycle.
        await page.locator('.rsi-fold-mode-btn[data-fold-mode="standard"]').click();
        await page.locator('.rsi-turn-fold-preview').first().waitFor({ state: 'visible' });
        await settleNativeFrames();

        if (r >= WARMUP) {
          samples.fold_compact.push(tCompact);
          samples.fold_standard.push(tStandard);
          samples.fold_verbose.push(tVerbose);
        }
      }
      workEq.fold_compact = compactOk && turnCount === FOLD_TURNS;
      workEq.fold_standard = standardOk && turnCount === FOLD_TURNS;
      workEq.fold_verbose = verboseOk && turnCount === FOLD_TURNS;
      if (captureScreenshots) {
        await page.screenshot({ path: join(report, 'fold-200.png') });
      }
    }

    // Close SessionPanel and switch to a clean session for Workload B (100k live stream).
    if (await panelToggle.getAttribute('aria-expanded') !== 'true') await panelToggle.click();
    const streamSessionId = 'conv-stream-100k';
    const streamCreated = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation', {
      workspace_id: workspace.id,
      fresh: streamSessionId,
      agent_preset_id: null,
    });
    assert.equal(streamCreated.status, 200);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-session-id="${streamSessionId}"]`).click();
    await page.locator(`[data-session-id="${streamSessionId}"].is-active`).waitFor({ state: 'visible' });
    const editor = page.locator('textarea[name="prompt"]');
    await editor.waitFor({ state: 'visible' });
    // Warm up and attach conv-stream-100k outside timing/ceremony so steady-state live streaming is measured.
    await editor.fill('STREAM_ATTACH_WARMUP');
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({ hasText: 'Ack:' }).first().waitFor({ state: 'visible' });
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });

    let lifecycle3Ceremony = null;
    if (ceremonyOnly) {
      const payload = streamPayloads[0];
      await editor.fill('STREAM_100K_ROUND_0');
      await readBrowserCalls(page);
      await armClickTimer(page, 'native-stream', payload.endMarker);
      await page.locator('[data-action="send-prompt"]').click();
      await page.evaluate(() => window.__scaleSampleMs);
      lifecycle3Ceremony = await readBrowserCalls(page);
    } else {
      let streamOk = true;
      for (let r = 0; r < ROUNDS; r++) {
        const payload = streamPayloads[r];
        await editor.fill(`STREAM_100K_ROUND_${r}`);
        await armClickTimer(page, 'native-stream', payload.endMarker);
        await page.locator('[data-action="send-prompt"]').click();
        const tStream = await page.evaluate(() => window.__scaleSampleMs);

        const reply = page.locator('.rsi-entry-assistant .rsi-entry-body').last();
        if (!await matchesStreamContent(reply, payload.fullText)) streamOk = false;
        if (r >= WARMUP) {
          samples.stream_100k.push(tStream);
        }
      }
      workEq.stream_100k = streamOk;
      if (captureScreenshots) {
        await page.screenshot({ path: join(report, 'stream-100k.png') });
      }
    }

    await page.close();
    if (ceremonyOnly) {
      return {
        product,
        browser_calls: {
          lifecycle_3: lifecycle3Ceremony,
          lifecycle_4: lifecycle4Ceremony,
        },
      };
    }
    return {
      product,
      turns: FOLD_TURNS,
      corpus_chars: corpus.totalChars,
      stream_chars: 100_000,
      samples_ms: samples,
      work_equivalent: workEq,
    };
  } catch (err) {
    failure = err;
    throw err;
  } finally {
    await finishFixture(
      failure,
      () => browser.close(),
      () => service.close(),
      () => modelServer.close(),
    );
  }
}

/* ---------- Reference Runner ---------- */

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

async function openReferenceWorkDetailsMenu(page) {
  const modal = page.getByRole('dialog', { name: /^Settings$/ });
  if (!(await modal.isVisible().catch(() => false))) {
    await page.getByRole('button', { name: 'Account menu', exact: true }).click();
    await page.getByRole('menuitem', { name: /^Settings\b/ }).click();
    await modal.waitFor({ state: 'visible' });
  }
  const generalNav = modal.locator('nav button').filter({ hasText: /^General$/ });
  if ((await generalNav.count()) > 0 && (await generalNav.first().getAttribute('aria-current')) !== 'true') {
    await generalNav.first().click();
  }
  await modal.getByText('Work details', { exact: true }).waitFor({ state: 'visible' });
  const triggerHandle = await page.evaluateHandle(() => {
    const dialog = document.querySelector('[role="dialog"][data-shortcut-modal="settings"]')
      || document.querySelector('[role="dialog"]');
    if (!dialog) return null;
    const titleEl = Array.from(dialog.querySelectorAll('div')).find(
      el => el.children.length === 0 && (el.textContent || '').trim() === 'Work details',
    );
    return titleEl?.parentElement?.parentElement?.querySelector('button[aria-haspopup="menu"]') ?? null;
  });
  const trigger = triggerHandle.asElement();
  assert(trigger, 'missing Work details selector button in Reference Settings');
  await trigger.click();
  await page.getByRole('menuitem', { name: 'Compact', exact: true }).waitFor({ state: 'visible' });
}

async function runReference(corpus, streamPayloads) {
  const workspace = await configureReferenceWorkspace(home, {
    disableTitleLlm: true,
  });
  const baseTs = 1_700_000_000_000;
  seedReferenceCorpus(home, {
    cwd: workspace,
    sessions: [
      {
        id: 'conv-fold-200',
        title: 'Fold Corpus 200 Turns',
        createdAt: baseTs,
        updatedAt: baseTs + FOLD_TURNS * 1000,
        turns: corpus.turns.map(t => ({
          prompt: t.prompt,
          stepReasoning: t.stepReasoning,
          reasoning: t.reasoning,
          reply: t.reply,
          toolName: t.toolName,
          toolArgs: t.toolArgs,
          toolOutput: t.toolOutput,
        })),
      },
    ],
    writeProjectionCache: true,
  });

  const turnsByNum = new Map(corpus.turns.map(t => [t.index, t]));
  const modelServer = await startScaleModelServer(turnsByNum, streamPayloads);
  const shell = launchShell({
    product,
    home,
    reference,
    environment: {
      DEEPSEEK_API_KEY: 'isolated-fixture-secret',
      DEEPSEEK_BASE_URL: modelServer.origin,
    },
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

    // Open the 200-turn seeded session.
    const row = page.locator('[data-row-key="session:conv-fold-200"]');
    await row.waitFor({ state: 'visible' });
    await row.click();
    await page.locator('[data-conversation-scroll] [data-chat-flow] [data-chat-flow-kind="assistant-step"]:not([hidden])').first().waitFor({ state: 'visible' });

    // Load all 200 turns outside timing by paging Load earlier until Turn 1 is mounted.
    for (let guard = 0; guard < 80; guard++) {
      const turn1Mounted = (await page.locator('[data-turn-process="1"], [data-chat-turn="1"]').count()) > 0;
      const loadEarlier = page.getByRole('button', { name: 'Load earlier', exact: true });
      const hasEarlier = (await loadEarlier.count()) > 0;
      if (turn1Mounted && !hasEarlier) break;
      if (hasEarlier) {
        const prevTurns = await page.locator('[data-turn-process]').count();
        await page.evaluate(() => {
          const sc = document.querySelector('[data-conversation-scroll]');
          if (sc) sc.scrollTop = 0;
        });
        await loadEarlier.click();
        await page.waitForFunction(
          prev =>
            document.querySelectorAll('[data-turn-process]').length > prev ||
            Boolean(document.querySelector('[data-turn-process="1"], [data-chat-turn="1"]')),
          prevTurns,
          { timeout: 30_000 },
        );
      } else if (!turn1Mounted) {
        await page.waitForTimeout(50);
      } else {
        break;
      }
    }
    assert.equal(await page.getByRole('button', { name: 'Load earlier', exact: true }).count(), 0, 'all 200 reference turns must be loaded');

    // Verify Turn 1 & Turn 200 boundary sentinels in loaded 200-turn transcript.
    await page.evaluate(() => {
      const sc = document.querySelector('[data-conversation-scroll]');
      if (sc) sc.scrollTop = 0;
    });
    await page.locator('[data-chat-flow]').filter({ hasText: 'FOLD_TURN_001_BOUNDARY' }).waitFor({ state: 'visible' });
    await page.evaluate(() => {
      const sc = document.querySelector('[data-conversation-scroll]');
      if (sc) sc.scrollTop = sc.scrollHeight;
    });
    await page.locator('[data-chat-flow]').filter({ hasText: 'FOLD_TURN_200_BOUNDARY' }).waitFor({ state: 'visible' });
    // Anchor viewport to Turn 1 (scrollTop = 0) matching Native so Turn 1's process/reasoning rows sit inside the viewport across all 3 modes.
    await page.evaluate(() => {
      const sc = document.querySelector('[data-conversation-scroll]');
      if (sc) {
        sc.scrollTop = 0;
        sc.dispatchEvent(new Event('scroll'));
      }
    });
    await page.locator('[data-chat-flow]').filter({ hasText: 'FOLD_TURN_001_BOUNDARY' }).waitFor({ state: 'visible' });

    const mountedTurns = await page.locator('button[data-turn-process]').count();
    assert(mountedTurns >= FOLD_TURNS - 1, `expected ~200 reference turns mounted, got ${mountedTurns}`);

    const samples = { fold_compact: [], fold_standard: [], fold_verbose: [], stream_100k: [] };
    const workEq = { fold_compact: false, fold_standard: false, fold_verbose: false, stream_100k: false };
    let lifecycle4Ceremony = null;

    const settleRefFrames = async () => {
      await page.waitForTimeout(350);
      await page.evaluate(async () => {
        const sc = document.querySelector('[data-conversation-scroll]');
        if (sc) {
          sc.scrollTop = 0;
          sc.dispatchEvent(new Event('scroll'));
        }
        await new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)));
      });
    };

    // Initialize Reference to Standard via the UI menu outside timing/ceremony (matching Native).
    await openReferenceWorkDetailsMenu(page);
    await page.getByRole('menuitem', { name: 'Standard', exact: true }).click();
    await page.waitForFunction(
      () => document.querySelectorAll('[data-variant="think"][data-preview]').length >= 199
        && document.querySelectorAll('[data-turn-process-hidden][hidden]').length >= 199
        && document.querySelectorAll('[data-step-process][hidden]').length >= 199,
    );
    await settleRefFrames();

    if (ceremonyOnly) {
      await openReferenceWorkDetailsMenu(page);
      await settleRefFrames();
      await readBrowserCalls(page);
      for (const [mode, label] of [['verbose', 'Verbose'], ['standard', 'Standard'], ['compact', 'Compact']]) {
        if ((await page.getByRole('menuitem', { name: label, exact: true }).count()) === 0) {
          await openReferenceWorkDetailsMenu(page);
        }
        await armClickTimer(page, 'ref-fold', mode);
        await page.getByRole('menuitem', { name: label, exact: true }).click();
        await page.evaluate(() => window.__scaleSampleMs);
      }
      lifecycle4Ceremony = await readBrowserCalls(page);
      const settingsDialog = page.getByRole('dialog', { name: /^Settings$/ });
      await settingsDialog.getByRole('button', { name: 'Close', exact: true }).click();
      await settingsDialog.waitFor({ state: 'hidden' });
    } else {
      let compactOk = true;
      let standardOk = true;
      let verboseOk = true;
      for (let r = 0; r < ROUNDS; r++) {
        // 1. standard -> verbose (unfold all 200 turns)
        await openReferenceWorkDetailsMenu(page);
        await armClickTimer(page, 'ref-fold', 'verbose');
        await page.getByRole('menuitem', { name: 'Verbose', exact: true }).click();
        const tVerbose = await page.evaluate(() => window.__scaleSampleMs);
        verboseOk &&= await page.evaluate(
          minTurns =>
            document.querySelectorAll('button[data-turn-process]:not([disabled])').length === 0 &&
            document.querySelectorAll('button[data-turn-process][disabled]').length >= minTurns &&
            document.querySelectorAll('[data-turn-process-hidden]').length === 0 &&
            document.querySelectorAll('[data-chat-group-part="reasoning"]:not([hidden])').length > 0,
          FOLD_TURNS - 1,
        );
        await settleRefFrames();

        // 2. verbose -> standard (fold all 200 turns into Standard)
        await openReferenceWorkDetailsMenu(page);
        await armClickTimer(page, 'ref-fold', 'standard');
        await page.getByRole('menuitem', { name: 'Standard', exact: true }).click();
        const tStandard = await page.evaluate(() => window.__scaleSampleMs);
        standardOk &&= await page.evaluate(
          minTurns =>
            document.querySelectorAll('[data-variant="think"][data-preview]').length >= minTurns &&
            document.querySelectorAll('[data-turn-process-hidden][hidden]').length >= minTurns &&
            document.querySelectorAll('[data-step-process][hidden]').length >= minTurns &&
            document.querySelectorAll('button[data-turn-process]:not([disabled])').length >= minTurns,
          FOLD_TURNS - 1,
        );
        await settleRefFrames();

        // Untimed setup: restore verbose + settle frames before measuring verbose -> compact.
        await openReferenceWorkDetailsMenu(page);
        await page.getByRole('menuitem', { name: 'Verbose', exact: true }).click();
        await page.waitForFunction(
          () => document.querySelectorAll('button[data-turn-process][disabled]').length >= 199
            && document.querySelectorAll('[data-turn-process-hidden]').length === 0,
        );
        await settleRefFrames();

        // 3. verbose -> compact (fold all 200 turns into Compact)
        await openReferenceWorkDetailsMenu(page);
        await armClickTimer(page, 'ref-fold', 'compact');
        await page.getByRole('menuitem', { name: 'Compact', exact: true }).click();
        const tCompact = await page.evaluate(() => window.__scaleSampleMs);
        compactOk &&= await page.evaluate(
          minTurns =>
            document.querySelectorAll('[data-variant="think"][data-preview]').length === 0 &&
            document.querySelectorAll('[data-turn-process-hidden][hidden]').length >= minTurns &&
            document.querySelectorAll('[data-step-process][hidden]').length >= minTurns &&
            document.querySelectorAll('button[data-turn-process]:not([disabled])').length >= minTurns,
          FOLD_TURNS - 1,
        );
        await settleRefFrames();

        // Untimed reset to standard + settle 2 frames before next cycle.
        await openReferenceWorkDetailsMenu(page);
        await page.getByRole('menuitem', { name: 'Standard', exact: true }).click();
        await page.waitForFunction(
          () => document.querySelectorAll('[data-variant="think"][data-preview]').length >= 199
            && document.querySelectorAll('[data-turn-process-hidden][hidden]').length >= 199
            && document.querySelectorAll('[data-step-process][hidden]').length >= 199,
        );
        await settleRefFrames();

        if (r >= WARMUP) {
          samples.fold_compact.push(tCompact);
          samples.fold_standard.push(tStandard);
          samples.fold_verbose.push(tVerbose);
        }
      }
      const settingsDialog = page.getByRole('dialog', { name: /^Settings$/ });
      await settingsDialog.getByRole('button', { name: 'Close', exact: true }).click();
      await settingsDialog.waitFor({ state: 'hidden' });
      workEq.fold_compact = compactOk;
      workEq.fold_standard = standardOk;
      workEq.fold_verbose = verboseOk;
      if (captureScreenshots) {
        await page.screenshot({ path: join(report, 'fold-200.png') });
      }
    }

    // Workload B: fresh session for 100k live streaming Delta.
    await page.getByRole('button', { name: /^New (session|chat)\b/i }).first().click();
    const composer = page.locator('[data-composer-input][contenteditable="true"]');
    await composer.waitFor({ state: 'visible' });
    const sendBtn = page.getByRole('button', { name: 'Send message', exact: true });
    // Warm up and attach Reference's fresh session outside timing/ceremony matching Native.
    await fillReferenceSeed(composer, sendBtn, 'STREAM_ATTACH_WARMUP');
    await sendBtn.click();
    await page.locator('[data-chat-flow-kind="assistant-step"]:not([hidden])').filter({ hasText: 'Ack:' }).first().waitFor({ state: 'visible' });
    await page.getByRole('button', { name: 'Stop generating', exact: true }).waitFor({ state: 'hidden' });

    let lifecycle3Ceremony = null;
    if (ceremonyOnly) {
      const payload = streamPayloads[0];
      await fillReferenceSeed(composer, sendBtn, 'STREAM_100K_ROUND_0');
      await readBrowserCalls(page);
      await armClickTimer(page, 'ref-stream', payload.endMarker);
      await sendBtn.click();
      await page.evaluate(() => window.__scaleSampleMs);
      lifecycle3Ceremony = await readBrowserCalls(page);
    } else {
      let streamOk = true;
      for (let r = 0; r < ROUNDS; r++) {
        const payload = streamPayloads[r];
        await fillReferenceSeed(composer, sendBtn, `STREAM_100K_ROUND_${r}`);
        await armClickTimer(page, 'ref-stream', payload.endMarker);
        await sendBtn.click();
        const tStream = await page.evaluate(() => window.__scaleSampleMs);

        const reply = page.locator('[data-chat-flow-kind="assistant-step"]:not([hidden])').last();
        if (!await matchesStreamContent(reply, payload.fullText)) streamOk = false;
        if (r >= WARMUP) {
          samples.stream_100k.push(tStream);
        }
      }
      workEq.stream_100k = streamOk;
      if (captureScreenshots) {
        await page.screenshot({ path: join(report, 'stream-100k.png') });
      }
    }

    await page.close();
    if (ceremonyOnly) {
      return {
        product,
        browser_calls: {
          lifecycle_3: lifecycle3Ceremony,
          lifecycle_4: lifecycle4Ceremony,
        },
      };
    }
    return {
      product,
      turns: FOLD_TURNS,
      corpus_chars: corpus.totalChars,
      stream_chars: 100_000,
      samples_ms: samples,
      work_equivalent: workEq,
    };
  } catch (err) {
    failure = err;
    throw err;
  } finally {
    await finishFixture(
      failure,
      () => browser.close(),
      () => shell.close(),
      () => modelServer.close(),
    );
  }
}

const corpus = build200TurnCorpus();
const streamPayloads = Array.from({ length: ROUNDS }, (_, r) => build100kStreamPayload(r));
const output = product === 'native'
  ? await runNative(corpus, streamPayloads)
  : await runReference(corpus, streamPayloads);

const outFile = join(report, ceremonyOnly ? 'ceremony.json' : 'result.json');
await writeFile(outFile, JSON.stringify(output, null, 2) + '\n', 'utf8');
