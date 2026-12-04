import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { fixtureReply, startService } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, launchBrowserOptions, protocols, readSessionHistory,
  registerWorkspace, rsiApi, waitForWorkbench } from '../web-product/workbench-browser.mjs';
import { launchShell } from './shell-process.mjs';
import { measureConversationOpen, measureTrajectorySwitch } from './conversation-open.mjs';
import { decodeMuxFrame, MuxFrameKind } from '../../../apps/web/src/kernel/mux-client.ts';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const captureScreenshots = process.argv.includes('--screenshots');
const measureOpen = process.argv.includes('--conversation-open');
const measureSwitch = process.argv.includes('--trajectory-switch');
const measureTiming = measureOpen || measureSwitch;
const sampler = fileURLToPath(new URL('./session_storage.py', import.meta.url));
const turns = measureTiming ? 240 : 45;
const prompts = Array.from({ length: turns }, (_, index) => 'Storage corpus turn ' + String(index + 1).padStart(2, '0'));
const snapshots = {};
function sample(root, phase) {
  if (measureTiming) return;
  snapshots[phase] = JSON.parse(execFileSync(process.env.RSI_STORAGE_PYTHON,
    [sampler, product, root, phase], { encoding: 'utf8' }));
}

async function messagesProvider() {
  const requests = [];
  const server = createServer(async (request, response) => {
    if (request.method !== 'POST' || !request.url.endsWith('/messages')) {
      response.writeHead(404).end();
      return;
    }
    try {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
      const prompt = JSON.stringify(body.messages.at(-1)).match(/Storage corpus turn [0-9]+/)?.[0];
      requests.push(prompt ?? 'auxiliary');
      response.writeHead(200, { 'content-type': 'text/event-stream' });
      const send = event => response.write('event: ' + event.type + '\ndata: ' + JSON.stringify(event) + '\n\n');
      send({ type: 'message_start', message: { id: 'fixture-' + requests.length, type: 'message',
        role: 'assistant', model: body.model, content: [], usage: { input_tokens: 3, output_tokens: 0 } } });
      send({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } });
      send({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: fixtureReply(prompt ?? 'auxiliary') } });
      send({ type: 'content_block_stop', index: 0 });
      send({ type: 'message_delta', delta: { stop_reason: 'end_turn', stop_sequence: null }, usage: { output_tokens: 23 } });
      send({ type: 'message_stop' });
      response.end();
    } catch {
      if (!response.headersSent) response.writeHead(400);
      response.end();
    }
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return { requests, origin: 'http://127.0.0.1:' + server.address().port, async close() {
    const closed = new Promise(resolve => server.close(resolve));
    server.closeAllConnections();
    await closed;
  } };
}

async function privateDraft(editor, root) {
  sample(root, 'workspace_ready');
  await editor.fill('Unsaved private draft');
  await editor.press('Tab');
  sample(root, 'private_draft');
  await editor.fill('');
}

async function nativeCorpus(page) {
  const service = await startService({ binary, assets, report, foregroundHost: true });
  const root = dirname(service.workspace);
  let finished = false;
  let measuring = true;
  const turnCalls = { submits: 0, attachment_reads: 0 };
  function observe(path) {
    if (!measuring) return;
    if (path.endsWith('/session/submit/7/mutation')) turnCalls.submits++;
    if (turnCalls.submits && path.endsWith('/session/attach/9/read')) turnCalls.attachment_reads++;
  }
  page.on('request', request => observe(new URL(request.url()).pathname));
  page.on('websocket', socket => socket.on('framesent', ({payload}) => {
    if (measuring && Buffer.isBuffer(payload) && payload[0] === MuxFrameKind.OpenCall) {
      observe(JSON.parse(Buffer.from(decodeMuxFrame(payload).jsonBytes).toString()).path);
    }
  }));
  try {
    await connectWithDeviceReceipt(page, service.origin, service.register('Session storage measurement'));
    const workspace = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-action="select-workspace"][data-workspace-id="${workspace.id}"]`).click();
    const editor = page.locator('textarea[name="prompt"]');
    if (!measureTiming) await privateDraft(editor, root);
    const fresh = 'sess_storage_fixture';
    const opened = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation',
      { workspace_id: workspace.id, fresh, agent_preset_id: null });
    assert.equal(opened.status, 200);
    assert.equal(opened.body.header?.session_id ?? opened.body.session_id, fresh);
    sample(root, 'shared_blank');
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('[data-session-id="' + fresh + '"]').click();
    for (const prompt of prompts) {
      await editor.fill(prompt);
      await page.locator('[data-action="send-prompt"]').click();
      await page.locator('.rsi-entry-assistant').filter({ hasText: 'Reviewed: ' + prompt }).last().waitFor();
      await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });
    }
    measuring = false;
    assert.equal(turnCalls.submits, prompts.length);
    const seedRequests = service.provider.requests.length;
    assert.deepEqual(service.provider.requests.map(request => request.prompt)
      .filter(prompt => prompt.startsWith('Storage corpus turn ')), prompts);
    const history = await readSessionHistory(page, fresh);
    const open_ms = measureOpen ? await measureConversationOpen(page,
      page.locator('[data-session-id="' + fresh + '"]'), 'Reviewed: ' + prompts.at(-1),
      () => waitForWorkbench(page)) : undefined;
    const switch_ms = measureSwitch ? await measureTrajectorySwitch(page, prompts.at(-1), product) : undefined;
    assert.equal(service.provider.requests.length, measureTiming ? seedRequests : prompts.length);
    sample(root, 'running');
    if (captureScreenshots) await page.screenshot({ path: join(report, 'conversation.png') });
    await page.close();
    finished = true;
    return { durable_seq: history.durable_seq, requests: service.provider.requests.length, turn_calls: turnCalls, open_ms, switch_ms };
  } finally {
    await service.close(() => { if (finished) sample(root, 'stopped'); });
  }
}

async function referenceCorpus(page) {
  const provider = await messagesProvider();
  let open_ms;
  let switch_ms;
  try {
    const shell = launchShell({ product, home, reference, environment: {
      DEEPSEEK_API_KEY: 'isolated-fixture-secret', DEEPSEEK_BASE_URL: provider.origin } });
    try {
      const link = await shell.ticket;
      try {
        await page.goto(link, { waitUntil: 'domcontentloaded' });
      } catch (error) {
        throw new Error(error.message.replaceAll(link, '[launch link]'));
      }
      await page.getByRole('button', { name: 'Continue', exact: true }).click();
      const editor = page.locator('[contenteditable="true"]').first();
      const onboarding = page.getByRole('heading', { name: 'Get started' });
      await onboarding.or(editor).first().waitFor();
      if (await onboarding.isVisible()) await page.getByRole('button', { name: 'Close', exact: true }).click();
      await page.getByText('Default workspace', { exact: true }).first().waitFor();
      if (!measureTiming) await privateDraft(editor, home);
      for (const prompt of prompts) {
        await editor.fill(prompt);
        await page.getByRole('button', { name: 'Send message', exact: true }).click();
        await page.getByText('Reviewed: ' + prompt, { exact: true }).last().waitFor();
      }
      assert.deepEqual([...new Set(provider.requests.filter(prompt => prompts.includes(prompt)))], prompts);
      const seedRequests = provider.requests.length;
      if (measureOpen) {
        const selected = page.locator('[data-row-key^="session:"][aria-selected="true"]');
        const id = await selected.getAttribute('data-row-key');
        const row = page.locator('[data-row-key=' + JSON.stringify(id) + ']');
        open_ms = await measureConversationOpen(page, row, 'Reviewed: ' + prompts.at(-1),
          () => editor.waitFor());
      }
      if (measureSwitch) switch_ms = await measureTrajectorySwitch(page, prompts.at(-1), product);
      assert.equal(provider.requests.length, seedRequests, 'viewing saved history sent a model request');
      sample(home, 'running');
      if (captureScreenshots) await page.screenshot({ path: join(report, 'conversation.png') });
      await page.close();
    } catch (error) {
      if (captureScreenshots && !page.isClosed()) {
        await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
      }
      throw new Error(`Reference session stopped after ${provider.requests.length} provider requests. ${shell.diagnostic()}`, {cause:error});
    } finally {
      await shell.close();
    }
    sample(home, 'stopped');
    return { requests: provider.requests.length, request_labels: provider.requests, open_ms, switch_ms };
  } finally {
    await provider.close();
  }
}

const browser = await chromium.launch(launchBrowserOptions());
try {
  const page = await browser.newPage({ ignoreHTTPSErrors: true, locale: 'en', viewport: { width: 1440, height: 900 } });
  try {
    const evidence = product === 'native' ? await nativeCorpus(page) : await referenceCorpus(page);
    await writeFile(join(report, 'result.json'), JSON.stringify({ turns: prompts.length,
      browser: browser.version(), ...evidence, ...(measureTiming ? {} : {snapshots}) }, null, 2));
  } catch (error) {
    if (product === 'native' && captureScreenshots && !page.isClosed()) {
      await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    }
    throw error;
  }
} finally {
  await browser.close();
}
