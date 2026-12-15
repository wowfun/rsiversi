import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { startService } from '../web-product/service.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import { connectWithLocalLaunch, launchBrowserOptions, protocols, readSessionHistory,
  fixtureDefaultWorkspace, rsiApi, waitForWorkbench } from '../web-product/workbench-browser.mjs';
import { verifyRecovery } from './native-recovery.mjs';
import { measureBrowserFields } from './browser-storage.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { fillReferenceSeed } from './idle-workbench.mjs';
import { launchShell } from './shell-process.mjs';
import { measureConversationOpen, measureTrajectorySwitch, verifyChatBoundaries, verifyStoredTurns } from './conversation-open.mjs';
import { decodeMuxFrame, MuxFrameKind } from '../../../apps/web/src/kernel/mux-client.ts';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const captureScreenshots = process.argv.includes('--screenshots');
const measureOpen = process.argv.includes('--conversation-open');
const measureSwitch = process.argv.includes('--trajectory-switch');
const measureTiming = measureOpen || measureSwitch;
const measureBlank = process.argv.includes('--shared-blank');
const sampler = fileURLToPath(new URL('./session_storage.py', import.meta.url));
const turns = measureBlank ? 1 : measureTiming ? 240 : 45;
const prompts = Array.from({ length: turns }, (_, index) => 'Storage corpus turn ' + String(index + 1).padStart(2, '0'));
const snapshots = {};
function sample(root, phase) {
  if (measureTiming) return;
  snapshots[phase] = JSON.parse(execFileSync(process.env.RSI_STORAGE_PYTHON,
    [sampler, product, root, phase], { encoding: 'utf8' }));
}

async function privateDraft(editor, root) {
  sample(root, 'workspace_ready');
  await editor.fill('Unsaved private draft');
  await editor.press('Tab');
  sample(root, 'private_draft');
  await editor.fill('');
}

async function captureConversation(page) {
  if (captureScreenshots) await page.screenshot({ path: join(report, 'conversation.png') });
}

async function timeConversation(page, row, ready, readPage) {
  const last = prompts.at(-1);
  const samples = measureOpen
    ? { open_ms: await measureConversationOpen(page, row, 'Reviewed: ' + last, ready) }
    : { switch_ms: await measureTrajectorySwitch(page, last, product, row) };
  await captureConversation(page);
  await verifyChatBoundaries(page, product, prompts);
  return { ...samples, ...await verifyStoredTurns(prompts, readPage) };
}

async function nativeHistory(page, target, before) {
  const response = await rsiApi(page, protocols.session, 'session', 'conversation-history', 12, 'read',
    { target, input: { before: before ?? null, limit: 128, include_inherited: false } });
  assert.equal(response.status, 200);
  assert.equal(response.body.target, target);
  const { entries, durable_seq: cursor, next_before_seq: next } = response.body.body;
  return { entries, cursor, next };
}

function referenceHistory(page, sessionId, beforeSeq, throughSeq) {
  return page.evaluate(async request => {
    const method = 'session/events';
    const response = await fetch('api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: crypto.randomUUID(), method, payload: { args: { request } } }),
    });
    const { result } = await response.json();
    if (!result?.ok) throw Error('Cannot read committed session events');
    const { records, cursor, hasMore } = result.value;
    const entries = [];
    for (const { event: { type, data } } of records) {
      const user = type === 'user/message' && data.source.kind === 'user';
      if (!user && type !== 'assistant/message') continue;
      const content = user ? data.content : data.message.content;
      entries.push({ role: user ? 'user' : 'assistant', text: content.map(part => part.text).join('') });
    }
    return { entries, cursor, next: hasMore ? records[0].event.seq : undefined };
  }, { address: { kind: 'session', sessionId }, beforeSeq, throughSeq, maxMessages: 128 });
}

async function nativeCorpus(page) {
  const service = await startService({ binary, assets, report, localWeb: true, defaultWorkspace: true, foregroundHost: measureBlank });
  const root = dirname(service.home);
  let finished = false;
  let failure;
  let measuring = true;
  const turnCalls = { submits: 0, attachment_reads: 0 };
  function observe(path) {
    if (!measuring) return;
    if (path.endsWith('/session/submit/8/mutation')) turnCalls.submits++;
    if (turnCalls.submits && path.endsWith('/session/attach/9/read')) turnCalls.attachment_reads++;
  }
  page.on('request', request => observe(new URL(request.url()).pathname));
  page.on('websocket', socket => socket.on('framesent', ({payload}) => {
    if (!measuring) return;
    if (typeof payload === 'string' && payload.startsWith('01:')) {
      const nl = payload.indexOf('\n');
      const head = nl === -1 ? payload : payload.slice(0, nl);
      const secondColon = head.indexOf(':', 3);
      if (secondColon !== -1) observe(head.slice(secondColon + 1));
    } else if (Buffer.isBuffer(payload) && payload[0] === MuxFrameKind.OpenCall) {
      observe(JSON.parse(Buffer.from(decodeMuxFrame(payload).jsonBytes).toString()).path);
    }
  }));
  try {
    await connectWithLocalLaunch(page, service.launchUrl);
    const workspace = await fixtureDefaultWorkspace(page, service.home);
    const editor = page.locator('textarea[name="prompt"]');
    if (!measureTiming && !measureBlank) await privateDraft(editor, root);
    const fresh = 'sess_storage_fixture';
    const opened = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation',
      { workspace_id: workspace.id, fresh, agent_preset_id: null });
    assert.equal(opened.status, 200);
    assert.equal(opened.body.header?.session_id ?? opened.body.session_id, fresh);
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
    if (measureBlank) {
      sample(root, 'prepared');
      const id = 'sess_second_blank';
      const blank = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation',
        {workspace_id:workspace.id, fresh:id, agent_preset_id:null});
      assert.equal(blank.status, 200);
      assert.equal(blank.body.header?.session_id ?? blank.body.session_id, id);
      sample(root, 'shared_blank');
      await page.goto('about:blank');
      await service.restart(undefined, {crashHost:true});
      await connectWithLocalLaunch(page, service.launchUrl);
      for (const session of [id, fresh]) {
        const row = page.locator('.rsi-session-item[data-session-id="' + session + '"]');
        await row.click();
        await page.locator('[aria-current="page"][data-session-id="' + session + '"]').waitFor();
        if (session === id) assert.equal(await page.locator('.rsi-entry-assistant').count(), 0);
        else await page.locator('.rsi-entry-assistant').filter({hasText:'Reviewed: ' + prompts[0]}).waitFor();
      }
      assert.equal(service.provider.requests.length, seedRequests);
      await page.close();
      return {previous_session:fresh, shared_blank_session:id, reopened:[id,fresh], requests:seedRequests};
    }
    const history = measureTiming
      ? await timeConversation(page, page.locator('[data-session-id="' + fresh + '"]'),
        () => waitForWorkbench(page), before => nativeHistory(page, fresh, before))
      : { durable_seq: (await readSessionHistory(page, fresh)).durable_seq };
    assert.equal(service.provider.requests.length, measureTiming ? seedRequests : prompts.length);
    sample(root, 'running');
    if (!measureTiming) snapshots.running.browser_fields = await measureBrowserFields(page);
    if (!measureTiming) await captureConversation(page);
    await page.close();
    finished = true;
    return { ...history, requests: service.provider.requests.length, turn_calls: turnCalls };
  } catch (error) {
    failure = error;
    if (captureScreenshots && !page.isClosed()) {
      await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    }
    throw error;
  } finally {
    await finishFixture(failure, () => service.close(() => { if (finished) sample(root, 'stopped'); }));
  }
}

async function referenceCorpus(page) {
  const provider = await messagesProvider();
  let history;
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
      const editor = page.locator('[data-composer-input][contenteditable="true"]');
      const send = page.getByRole('button', { name: 'Send message', exact: true });
      const onboarding = page.getByRole('heading', { name: 'Get started' });
      await onboarding.or(editor).first().waitFor();
      if (await onboarding.isVisible()) await page.getByRole('button', { name: 'Close', exact: true }).click();
      const selected = page.locator('[data-row-key^="session:"][aria-selected="true"]');
      await selected.getByText('New Session', { exact: true }).waitFor();
      if (!measureTiming && !measureBlank) await privateDraft(editor, home);
      for (const prompt of prompts) {
        if (prompt === prompts[0]) {
          await fillReferenceSeed(editor, send, prompt);
          await send.click();
          // Reference's initial Lexical draft hydration can clear the composer
          // right between fillReferenceSeed returning and send.click(). Retry
          // once if zero provider requests were sent and the editor is empty.
          const deadline = Date.now() + 5_000;
          while (provider.requests.length === 0 && Date.now() < deadline) {
            await new Promise(resolve => setTimeout(resolve, 100));
          }
          if (provider.requests.length === 0 && (await editor.innerText()).trim() === '') {
            await fillReferenceSeed(editor, send, prompt);
            await send.click();
          }
        } else {
          await editor.fill(prompt);
          await send.click();
        }
        await page.getByText('Reviewed: ' + prompt, { exact: true }).last().waitFor();
      }
      assert.deepEqual(provider.requests.filter(prompt => prompt.startsWith('Storage corpus turn ')), prompts);
      const seedRequests = provider.requests.length;
      if (measureBlank) {
        const previous = await selected.getAttribute('data-row-key');
        assert(previous?.startsWith('session:'));
        const newSession = page.getByRole('button', {name:/^new session$/i}).filter({hasText:/new session/i});
        await newSession.click({trial:true});
        sample(home, 'prepared');
        await newSession.click();
        await selected.getByText('New Session', {exact:true}).waitFor();
        const blank = await selected.getAttribute('data-row-key');
        assert(blank?.startsWith('session:') && blank !== previous);
        sample(home, 'shared_blank');
        assert.equal(provider.requests.length, seedRequests);
        await page.close();
        return {previous_session:previous, shared_blank_session:blank, requests:seedRequests};
      }
      if (measureTiming) {
        const id = await selected.getAttribute('data-row-key');
        assert(id?.startsWith('session:'));
        const row = page.locator('[data-row-key=' + JSON.stringify(id) + ']');
        const sessionId = id.slice('session:'.length);
        history = await timeConversation(page, row, () => editor.waitFor(),
          (before, cursor) => referenceHistory(page, sessionId, before, cursor));
      }
      assert.equal(provider.requests.length, seedRequests, 'viewing saved history sent a model request');
      sample(home, 'running');
      if (!measureTiming) snapshots.running.browser_fields = await measureBrowserFields(page);
      if (!measureTiming) await captureConversation(page);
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
    return { ...history, requests: provider.requests.length, request_labels: provider.requests };
  } finally {
    await provider.close();
  }
}

const browser = await chromium.launch(launchBrowserOptions());
try {
  const page = await browser.newPage({ ignoreHTTPSErrors: true, locale: 'en', viewport: { width: 1440, height: 900 } });
  const evidence = product === 'native' ? await nativeCorpus(page) : await referenceCorpus(page);
  if (product === 'native' && measureBlank) {
    evidence.recovery = await verifyRecovery(browser, binary, assets, join(report, 'recovery'),
      root => JSON.parse(execFileSync(process.env.RSI_STORAGE_PYTHON, [sampler, product, root, 'inventory'], {encoding:'utf8'})));
  }
  await writeFile(join(report, 'result.json'), JSON.stringify({ turns: prompts.length,
    browser: browser.version(), ...evidence, ...(measureTiming ? {} : {snapshots}) }, null, 2));
} finally {
  await browser.close();
}
