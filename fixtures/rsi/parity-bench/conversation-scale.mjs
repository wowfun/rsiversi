import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { loadEarlierTurns, nativeHistory, referenceHistory, verifyFoldTurns, verifyStreamWarmup } from './conversation-open.mjs';
import { startService } from '../web-product/service.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import {
  connectWithLocalLaunch,
  launchBrowserOptions,
  protocols,
  fixtureDefaultWorkspace,
  rsiApi,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';
import {
  configureReferenceWorkspace,
  launchShell,
  seedReferenceCorpus,
} from './shell-process.mjs';
import { seedNativeSessions } from './session-scale-browser.mjs';
import { observeBrowserOperations, startCollector } from './browser-operations.mjs';
import { scaleSeed } from './messages-provider.mjs';
import { matchesStreamContent } from './stream-content.mjs';
import { sendReferenceSeed, navigateShell } from './idle-workbench.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const ceremonyOnly = process.argv.includes('--ceremony');
const collector = ceremonyOnly ? await startCollector(product) : null;
const captureScreenshots = process.argv.includes('--screenshots');

const FOLD_TURNS = 200;
const foldSessionId = 'conv-fold-200';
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
    const line = `stage_${tag}_ok lines=${40 + i} checksum=${(i * 7919) % 65521}`;
    const toolOutput = `L1: ${line}\n`;
    totalChars += prompt.length + stepReasoning.length + reasoning.length + reply.length + toolOutput.length;
    turns.push({
      index: i,
      prompt,
      stepReasoning,
      reasoning,
      reply,
      toolName: 'read',
      toolArgs: JSON.stringify({ file_path: `src/stage_${tag}.ts` }),
      line,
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

async function startScaleModelServer(turns, streamPayloads) {
  const sockets = new Set();
  let foldRequests = 0;
  let messageId = 0;

  const server = createServer(async (req, res) => {
    try {
      const bufs = [];
      for await (const chunk of req) bufs.push(chunk);
      const body = JSON.parse(Buffer.concat(bufs).toString('utf8'));
      const prompt = scaleSeed(body);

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
          foldRequests++;
          const turn = turns[Number(foldMatch[1]) - 1];
          assert(turn, `missing fold turn ${foldMatch[1]}`);
          const callId = `call-${turn.index}-1`;
          const result = body.messages.findLast(m => m.tool_call_id === callId);
          if (!result) {
            assert(body.tools.some(tool=>tool.function.name === turn.toolName),"Legacy scale requires direct calls");
            const call = { index: 0, id: callId, type: 'function', function: { name: turn.toolName, arguments: turn.toolArgs } };
            res.write('data: ' + JSON.stringify({
              choices: [{ delta: { role: 'assistant', reasoning_content: turn.stepReasoning }, finish_reason: null }],
            }) + '\n\n');
            res.end('data: ' + JSON.stringify({
              choices: [{ delta: { tool_calls: [call] }, finish_reason: 'tool_calls' }],
              usage: { prompt_tokens: 120, completion_tokens: 80 },
            }) + '\n\ndata: [DONE]\n\n');
            return;
          }
          assert.equal(result.content, turn.toolOutput);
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
            id: `msg-scale-${++messageId}`,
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
    get foldRequests() {
      return foldRequests;
    },
    async close() {
      const closed = new Promise(resolve => server.close(resolve));
      for (const s of sockets) s.destroy();
      await closed;
    },
  };
}

async function checkFoldBoundaries(page, turns) {
  const native = product === 'native';
  const pane = page.locator('[data-conversation-scroll]');
  if (native) {
    assert.equal(Number(await page.locator('.rsi-turn-rail').getAttribute('data-turn-count')), turns.length);
  } else {
    const ids = await pane.locator('button[data-turn-process][data-turn-process-tool-calls="1"]')
      .evaluateAll(rows => rows.map(row => Number(row.dataset.turnProcess)));
    assert.deepEqual(ids, turns.map(turn => turn.index));
  }
  for (const turn of [turns.at(-1), turns[0]]) {
    await pane.evaluate((el, first) => { el.scrollTop = first ? 0 : el.scrollHeight; }, turn.index === 1);
    const row = native ? `[data-turn-number="${turn.index}"]` : `[data-chat-turn="${turn.index}"]`;
    await pane.locator(row).filter({ hasText: turn.prompt }).first().waitFor();
    const toggle = pane.locator(native ? `.rsi-turn-fold${row} > button` : `button[data-turn-process="${turn.index}"]`);
    await toggle.click();
    const group = pane.locator(`[data-step-process]${row} button[aria-expanded]`).first();
    await group.click();
    const detail = pane.locator(native ? `${row} summary` : `${row}[data-chat-flow-kind]`);
    for (const token of [turn.stepReasoning, JSON.parse(turn.toolArgs).file_path, turn.reasoning]) {
      await detail.filter({ hasText: token.split(':')[0] }).first().click({ trial: true });
    }
    await group.click();
    await toggle.click();
    assert.equal(await toggle.getAttribute('aria-expanded'), 'false');
  }
}

async function settleFold(page) {
  await page.locator('[data-conversation-scroll]').evaluate(async pane => {
    pane.scrollTop = 0;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
}

async function armFoldTimer(control, mode) {
  await control.evaluate((button, { mode, native }) => {
    const pane = document.querySelector('[data-conversation-scroll]');
    function laidOut() {
      const selector = native
        ? mode === 'verbose' ? '[data-turn-number="1"] .rsi-reasoning summary'
          : mode === 'standard' ? '[data-turn-number="1"] .rsi-turn-fold-preview'
          : '.rsi-turn-fold[data-turn-number="1"]:not(:has(.rsi-turn-fold-preview)) > button'
        : mode === 'verbose' ? '[data-chat-turn="1"] [data-chat-group-part="reasoning"]'
          : 'button[data-turn-process="1"]:enabled[aria-expanded="false"]';
      const row = pane.querySelector(selector);
      if (!row) return false;
      if (!native && mode !== 'verbose') {
        const preview = pane.querySelector('[data-chat-turn="1"] [data-variant="think"][data-preview]');
        if (Boolean(preview) !== (mode === 'standard')) return false;
      }
      const rect = row.getBoundingClientRect();
      const view = pane.getBoundingClientRect();
      return rect.width > 0 && rect.height > 0 && rect.bottom > view.top && rect.top < view.bottom;
    }
    window.__scaleSampleMs = new Promise((resolve, reject) => {
      document.addEventListener('click', () => {
        const start = performance.now();
        function measure() {
          const selected = native ? button.getAttribute('aria-pressed') === 'true' : button.innerText.trim().toLowerCase() === mode;
          if (selected && laidOut()) {
            const rect = button.getBoundingClientRect();
            const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
            if (button.contains(hit)) {
              resolve(performance.now() - start);
              return;
            }
          }
          if (performance.now() - start >= 30_000) reject(Error('Fold mode did not appear: ' + mode));
          else requestAnimationFrame(measure);
        }
        requestAnimationFrame(measure);
      }, { capture: true, once: true });
    });
  }, { mode, native: product === 'native' });
}

async function verifyMode(page, mode) {
  await page.waitForFunction(({ native, mode, turns }) => {
    const count = selector => document.querySelectorAll(selector).length;
    const verbose = mode === 'verbose';
    const standard = mode === 'standard';
    if (native) {
      const folded = count('.rsi-turn-fold');
      if (verbose) return folded === 0 && count('details.rsi-reasoning') > 0 && count('.rsi-tool-result') > 0;
      return folded > 0 && count('details.rsi-reasoning') === 0
        && count('.rsi-turn-fold-preview') === (standard ? folded : 0);
    }
    if (verbose) return count('button[data-turn-process]:disabled') === turns
      && count('[data-turn-process-hidden]') === 0 && count('[data-step-process][hidden]') === 0;
    return count('button[data-turn-process]:enabled[aria-expanded="false"]') === turns
      && count('[data-step-process][hidden]') === turns && count('[data-turn-process-hidden][hidden]') === turns * 3
      && count('[data-variant="think"][data-preview]') === (standard ? turns * 2 : 0);
  }, { native: product === 'native', mode, turns: FOLD_TURNS });
}

async function measureFolding(page, service) {
  const native = product === 'native';
  const details = page.locator('[data-action="session-details"]');
  const settings = page.getByRole('dialog', { name: /^Settings$/ });
  if (native) await details.click();
  const samples = { fold_compact: [], fold_standard: [], fold_verbose: [], stream_100k: [] };
  async function select(mode, sample = false) {
    const label = mode[0].toUpperCase() + mode.slice(1);
    const control = native ? page.locator(`[data-fold-mode="${mode}"]`) : await openReferenceWorkDetailsMenu(page);
    const action = native ? control : page.getByRole('menuitem', { name: label, exact: true });
    if (sample) await armFoldTimer(control, mode);
    await action.click();
    if (sample) samples['fold_' + mode].push(await page.evaluate(() => window.__scaleSampleMs));
    await settleFold(page);
    await verifyMode(page, mode);
  }

  await select('standard');
  let lifecycle4Ceremony;
  if (ceremonyOnly) {
    await collector.sample(page, service);
    for (const mode of ['verbose', 'standard', 'compact']) await select(mode);
    lifecycle4Ceremony = await collector.sample(page, service);
  } else {
    for (let r = 0; r < ROUNDS; r++) {
      // Time both ways out of Verbose. Preparation and verification are untimed.
      await select('verbose', true);
      await select('standard', true);
      await select('verbose');
      await select('compact', true);
      await select('standard');
    }
    for (const values of Object.values(samples)) values.splice(0, WARMUP);
  }

  if (native) {
    await details.click();
    assert.equal(await details.getAttribute('aria-expanded'), 'false');
  } else {
    await settings.getByRole('button', { name: 'Close', exact: true }).click();
    await settings.waitFor({ state: 'hidden' });
  }
  const first = page.locator(native ? '.rsi-turn-fold[data-turn-number="1"] > button' : 'button[data-turn-process="1"]');
  await first.click({ trial: true });
  if (!ceremonyOnly && captureScreenshots) await page.screenshot({ path: join(report, 'fold-200.png') });
  return { samples, lifecycle4Ceremony };
}

async function measureStreaming(page, payloads, folding, verified, corpusChars, service) {
  const native = product === 'native';
  const editor = page.locator(native ? '[data-composer-input]' : '[data-composer-input][contenteditable="true"]');
  const send = native ? page.locator('[data-action="send-prompt"]') : page.getByRole('button', { name: 'Send message', exact: true });
  const stop = native ? '[data-action="stop-turn"]' : 'button[aria-label="Stop generating"]';
  const answer = native ? '.rsi-entry-assistant .rsi-entry-body' : '[data-chat-flow-kind="assistant-step"]:not([hidden])';
  const reply = page.locator(answer).last();

  const warmup = 'STREAM_ATTACH_WARMUP';
  if (native) {
    await editor.fill(warmup);
    await send.click();
  } else {
    await sendReferenceSeed(editor, send, warmup);
  }
  await reply.filter({ hasText: 'Ack:' }).waitFor();
  await page.locator(stop).waitFor({ state: 'hidden' });

  const selected = native
    ? await page.locator('[data-session-id][aria-current="page"]').getAttribute('data-session-id')
    : (await page.locator('[data-row-key^="session:"][aria-selected="true"]').getAttribute('data-row-key')).slice('session:'.length);
  assert(selected && selected !== foldSessionId, 'streaming warmup landed in the folding session');
  await verifyStreamWarmup(warmup, (before, cursor) => native
    ? nativeHistory(page, selected, before) : referenceHistory(page, selected, before, cursor));

  const environment = page.locator('[data-session-panel]').getByText('Environment', { exact: true });
  await environment.waitFor();
  let lifecycle3;
  for (const [round, payload] of payloads.entries()) {
    await editor.fill(`STREAM_100K_ROUND_${round}`);
    if (ceremonyOnly) await collector.sample(page, service);
    await send.evaluate((button, { stop, answer, marker, native }) => {
      window.__scaleSampleMs = new Promise((resolve, reject) => {
        button.addEventListener('click', () => {
          const start = performance.now();
          function measure() {
            const running = document.querySelector(stop)?.getClientRects().length
              || (!native && document.querySelector('[data-chat-flow] [data-streaming]'));
            if (!running) {
              const replies = document.querySelectorAll(answer);
              const last = replies[replies.length - 1];
              if (last?.textContent.includes(marker) && last.getClientRects().length) {
                resolve(performance.now() - start);
                return;
              }
            }
            if (performance.now() - start >= 120_000) reject(Error('Stream did not settle'));
            else requestAnimationFrame(measure);
          }
          requestAnimationFrame(measure);
        }, { capture: true, once: true });
      });
    }, { stop, answer, marker: payload.endMarker, native });
    await send.click();
    const elapsed = await page.evaluate(() => window.__scaleSampleMs);
    if (ceremonyOnly) lifecycle3 = await collector.sample(page, service);
    assert(await matchesStreamContent(reply, payload.fullText), 'incomplete stream at round ' + round);
    if (round >= WARMUP) folding.samples.stream_100k.push(elapsed);
  }
  assert(await environment.isVisible(), 'streaming hid the session panel');
  if (!ceremonyOnly && captureScreenshots) await page.screenshot({ path: join(report, 'stream-100k.png') });
  await page.close();
  const evidence = { product, ...verified, turns: FOLD_TURNS, corpus_chars: corpusChars, stream_chars: 100_000 };
  if (ceremonyOnly) {
    return { ...evidence, lifecycle_totals: { lifecycle_3: collector.totals([lifecycle3]), lifecycle_4: collector.totals([folding.lifecycle4Ceremony]) } };
  }
  return {
    ...evidence,
    samples_ms: folding.samples,
    work_equivalent: { fold_compact: true, fold_standard: true, fold_verbose: true, stream_100k: true },
  };
}

async function runNative(corpus, streamPayloads) {
  const modelServer = await startScaleModelServer(corpus.turns, streamPayloads);
  const service = await startService({
    binary,
    assets,
    report,
    localWeb: true, defaultWorkspace: true,
    async configure({ config }) {
      const settings = join(config, "settings.json");
      await writeFile(settings, JSON.stringify({...JSON.parse(await readFile(settings,"utf8")),
        "rsi.agent-presets":{legacy_enabled:true, default:"standard"}}));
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
    const page = await context.newPage();
    if (ceremonyOnly) await observeBrowserOperations(page, product);
    page.setDefaultTimeout(120_000);

    await connectWithLocalLaunch(page, service.launchUrl);
    const workspace = await fixtureDefaultWorkspace(page, service.home);
    await mkdir(join(workspace.coordinates.path, 'src'));
    for (const turn of corpus.turns) {
      await writeFile(join(workspace.coordinates.path, JSON.parse(turn.toolArgs).file_path), turn.line);
    }

    // Seed deterministic 200-turn (>= 500k) session via Native session API.
    const created = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation', {
      workspace_id: workspace.id,
      fresh: foldSessionId,
      agent_preset_id: "standard",
    });
    assert.equal(created.status, 200);

    await seedNativeSessions(page, corpus.turns.map(({ prompt }) => ({ id: foldSessionId, prompt })));
    assert.equal(modelServer.foldRequests, FOLD_TURNS * 2);
    const verified = await verifyFoldTurns(corpus.turns, before => nativeHistory(page, foldSessionId, before));

    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-session-id="${foldSessionId}"]`).click();
    await page.locator('.rsi-entry-assistant').last().waitFor({ state: 'visible' });

    await loadEarlierTurns(page, product);
    await checkFoldBoundaries(page, corpus.turns);
    const folding = await measureFolding(page, service);

    await page.locator('[data-action="new-session"]:visible').first().click();
    await page.locator('.rsi-new-conversation').waitFor({ state: 'visible' });
    return await measureStreaming(page, streamPayloads, folding, verified, corpus.totalChars, service);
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
  if (!await modal.isVisible()) {
    await page.getByRole('button', { name: 'Account menu', exact: true }).click();
    await page.getByRole('menuitem', { name: /^Settings\b/ }).click();
    await modal.waitFor({ state: 'visible' });
  }
  const generalNav = modal.locator('nav button').filter({ hasText: /^General$/ });
  if ((await generalNav.count()) > 0 && (await generalNav.first().getAttribute('aria-current')) !== 'true') {
    await generalNav.first().click();
  }
  await modal.getByText('Work details', { exact: true }).waitFor({ state: 'visible' });
  const trigger = modal.getByText('Work details', { exact: true }).locator('../..').locator('button[aria-haspopup="menu"]');
  await trigger.click();
  await page.getByRole('menuitem', { name: 'Compact', exact: true }).waitFor({ state: 'visible' });
  return trigger;
}

async function runReference(corpus, streamPayloads) {
  const workspace = await configureReferenceWorkspace(home, {
    disableTitleLlm: true, legacy:true,
  });
  const baseTs = 1_700_000_000_000;
  seedReferenceCorpus(home, {
    cwd: workspace,
    sessions: [
      {
        id: foldSessionId,
        agentPreset: "standard",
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

  const modelServer = await startScaleModelServer(corpus.turns, streamPayloads);
  const shell = launchShell({
    collector,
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
    const page = await context.newPage();
    if (ceremonyOnly) await observeBrowserOperations(page, product);
    page.setDefaultTimeout(120_000);

    await navigateShell(page, link);
    await dismissReferenceIntro(page);

    // Open the 200-turn seeded session.
    const row = page.locator(`[data-row-key="session:${foldSessionId}"]`);
    await row.waitFor({ state: 'visible' });
    await row.click();
    await page.locator('[data-conversation-scroll] [data-chat-flow] [data-chat-flow-kind="assistant-step"]:not([hidden])').first().waitFor({ state: 'visible' });

    await loadEarlierTurns(page, product);
    const verified = await verifyFoldTurns(corpus.turns,
      (before, cursor) => referenceHistory(page, foldSessionId, before, cursor));
    await checkFoldBoundaries(page, corpus.turns);
    const folding = await measureFolding(page);

    // Workload B: fresh session for 100k live streaming Delta.
    await page.getByRole('button', { name: /^New Session$/i }).filter({ hasText: /new session/i }).click();
    await page.locator('[data-row-key^="session:"][aria-selected="true"]').getByText('New Session', { exact: true }).waitFor();
    return await measureStreaming(page, streamPayloads, folding, verified, corpus.totalChars);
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
const streamPayloads = Array.from({ length: ceremonyOnly ? 1 : ROUNDS }, (_, r) => build100kStreamPayload(r));
const output = product === 'native'
  ? await runNative(corpus, streamPayloads)
  : await runReference(corpus, streamPayloads);

const outFile = join(report, ceremonyOnly ? 'ceremony.json' : 'result.json');
await writeFile(outFile, JSON.stringify(output, null, 2) + '\n', 'utf8');

collector?.close();
