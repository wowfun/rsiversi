import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { startService, reviewedToolReply } from '../web-product/service.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import { connectWithLocalLaunch, launchBrowserOptions, protocols, readSessionHistory,
  fixtureDefaultWorkspace, rsiApi, waitForWorkbench } from '../web-product/workbench-browser.mjs';
import { verifyRecovery } from './native-recovery.mjs';
import { measureBrowserFields } from './browser-storage.mjs';
import { nativeReminder, referenceReminder } from './schedule.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { sendReferenceSeed, navigateShell } from './idle-workbench.mjs';
import { enableTeam, openHistorySearch, showDiffReview, showPanel } from './conversation-visual.mjs';
import { configureReferenceWorkspace, launchShell, readReferenceMarket, referenceMarketBundle } from './shell-process.mjs';
import {
  measureConversationOpen,
  measureConversationOpenFloor,
  measureTrajectorySwitch,
  measureTrajectorySwitchFloor,
  nativeHistory,
  referenceHistory,
  verifyChatBoundaries,
  verifyStoredTurns,
} from './conversation-open.mjs';
import { decodeMuxFrame, MuxFrameKind } from '../../../apps/web/src/kernel/mux-client.ts';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const captureScreenshots = process.argv.includes('--screenshots');
const measureOpen = process.argv.includes('--conversation-open');
const measureSwitch = process.argv.includes('--trajectory-switch');
const measureTiming = measureOpen || measureSwitch;
const measureBlank = process.argv.includes('--shared-blank');
const extended = process.argv.includes('--extended');
const populated = process.argv.includes('--populated');
const boardTask = {subject:'Inspect the storage report', description:'Review the file before delivery.'};
const populatedTurn = populated ? {
  seed:'Prepare a storage report and record one review task.',
  tool:{calls:[
    {name:'team_task_create', input:boardTask},
    product === 'native'
      ? {name:'apply_patch', input:{patch:'*** Begin Patch\n*** Add File: storage.txt\n+storage report\n*** End Patch\n'}}
      : {name:'write', input:{file_path:'storage.txt', content:'storage report\n'}},
  ]},
} : undefined;
const sampler = fileURLToPath(new URL('./session_storage.py', import.meta.url));
const turns = measureBlank ? 1 : measureTiming ? 240 : 45;
const prompts = Array.from({ length: turns }, (_, index) => 'Storage corpus turn ' + String(index + 1).padStart(2, '0'));
const snapshots = {};
function sample(root, phase, market) {
  if (measureTiming) return;
  snapshots[phase] = JSON.parse(execFileSync(process.env.RSI_STORAGE_PYTHON,
    [sampler, product, root, phase, ...(market ? ['--reference-market'] : [])],
    { encoding:'utf8', input:JSON.stringify(market) }));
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
  const verified = await verifyStoredTurns(prompts, readPage);
  const floor_samples_ms = measureOpen
    ? await measureConversationOpenFloor(page, 'Reviewed: ' + last, assets)
    : await measureTrajectorySwitchFloor(page, last, assets);
  return { ...samples, floor_samples_ms, ...verified };
}

async function resizeSidebar(page) {
  const selector = product === 'native' ? '.rsi-sidebar-divider' : '[data-side=sidebar]';
  const divider = page.locator(selector);
  const before = await divider.boundingBox();
  const x = before.x + before.width / 2;
  const y = before.y + before.height / 2;
  await page.mouse.move(x,y);
  await page.mouse.down();
  await page.mouse.move(x + 48,y);
  await page.mouse.up();
  const resized = () => page.waitForFunction(({selector, expected}) =>
    document.querySelector(selector)?.getBoundingClientRect().x === expected, {selector,expected:before.x + 48});
  await resized();
  await page.reload();
  await resized();
  return (await divider.boundingBox()).x - before.x;
}

async function rememberDenial(page, target, coordinates) {
  const call = {arguments:{path:'notes.txt'}, name:'read_file'};
  const scope = {tool_name:call.name, coordinates, sandbox:'read-only',
    request_sha256:createHash('sha256').update(JSON.stringify(call)).digest('hex')};
  const commands = await rsiApi(page, protocols.session, 'session', 'commands', 2, 'read', {target,input:null});
  assert.equal(commands.status, 200);
  assert.equal(commands.body.body.revision.kind, 'durable');
  const saved = await rsiApi(page, protocols.session, 'session', 'execute-command', 3, 'mutation', {target,input:{
    expected_revision:commands.body.body.revision, request_id:'store-denial', command:'rsi.permission.remember',
    arguments:{action:'save',rule:{scope,allow:false}},
  }});
  assert.equal(saved.status, 200);
}

async function selectNativeSession(page, sessionId) {
  const row = page.locator('.rsi-session-item[data-session-id="' + sessionId + '"]');
  if (await row.count()) await row.click();
  else await page.locator('[data-action="new-session"]').first().click();
  await page.locator('[aria-current="page"][data-session-id="' + sessionId + '"]').waitFor();
}

async function populate(page, editor, id, provider) {
  const native = product === 'native';
  const before = provider.requests.length;
  await enableTeam(page, native, false);
  await editor.fill(populatedTurn.seed);
  const send = native ? page.locator('[data-action="send-prompt"]') : page.getByRole('button', {name:'Send message', exact:true});
  await send.click();
  await page.getByText(reviewedToolReply, {exact:true}).last().waitFor();
  await showPanel(page, native);
  await page.locator('[data-session-panel]').getByText(boardTask.subject, {exact:true}).waitFor();
  await showDiffReview(page, native);
  const added = native ? page.locator('#rsi-inspector .rsi-diff-add').filter({hasText:/^\+storage report$/})
    : page.getByText('storage report', {exact:true});
  await added.last().waitFor();
  await page.waitForFunction(() => Object.keys(localStorage).some(key =>
    key.includes('.sidebar-right.v1') && localStorage.getItem(key)?.length > 2));
  await openHistorySearch(page, native, false, prompts[0]);
  await page.keyboard.press('Escape');
  const scheduled = provider.requests.length;
  const schedule = await (native ? nativeReminder : referenceReminder)(page, id);
  schedule.provider_requests = provider.requests.length - scheduled;
  return {team:true, diff:true, dock:true, search:true, schedule, provider_requests:provider.requests.length-before};
}

async function nativeCorpus(page) {
  const service = await startService({ binary, assets, report, localWeb: true, defaultWorkspace: true, foregroundHost: measureBlank, scriptedTurn:populatedTurn });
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
    await selectNativeSession(page, fresh);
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
        await selectNativeSession(page, session);
        if (session === id) assert.equal(await page.locator('.rsi-entry-assistant').count(), 0);
        else await page.locator('.rsi-entry-assistant').filter({hasText:'Reviewed: ' + prompts[0]}).waitFor();
      }
      assert.equal(service.provider.requests.length, seedRequests);
      await page.close();
      return {previous_session:fresh, shared_blank_session:id, reopened:[id,fresh], requests:seedRequests};
    }
    let extensions;
    if (populated) extensions = await populate(page, editor, fresh, service.provider);
    if (extended) {
      await rememberDenial(page, fresh, workspace.coordinates);
      const sidebar_delta = await resizeSidebar(page);
      await page.locator('[data-session-id="' + fresh + '"]').click();
      await page.locator('[data-action="permission-options"]:enabled').click();
      const denial = page.locator('[data-action=forget-tool]').filter({hasText:'Forget deny rule for read_file'});
      await denial.waitFor();
      assert((await denial.textContent()).includes(workspace.coordinates.path));
      if (captureScreenshots) await page.screenshot({path:join(report,'saved-rule.png')});
      await page.keyboard.press('Escape');
      assert.equal(service.provider.requests.length, seedRequests);
      const schedule = await nativeReminder(page, fresh, captureScreenshots && report);
      schedule.provider_requests = service.provider.requests.length - seedRequests;
      const {exerciseMarket} = await import('./market.mjs');
      const market = await exerciseMarket(page, 'native');
      extensions = {sidebar_delta, remembered_denial:true, schedule, market};
    }
    const history = measureTiming
      ? await timeConversation(page, page.locator('[data-session-id="' + fresh + '"]'),
        () => waitForWorkbench(page), before => nativeHistory(page, fresh, before))
      : { durable_seq: (await readSessionHistory(page, fresh)).durable_seq };
    assert.equal(service.provider.requests.length, seedRequests + (extensions?.provider_requests ?? extensions?.schedule.provider_requests ?? 0));
    if (!measureTiming) assert.equal(seedRequests, prompts.length);
    sample(root, 'running');
    if (!measureTiming) snapshots.running.browser_fields = await measureBrowserFields(page);
    if (!measureTiming) await captureConversation(page);
    await page.close();
    finished = true;
    return { ...history, requests: service.provider.requests.length, turn_calls: turnCalls, extensions };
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
  if (populated) {
    const workspace = await configureReferenceWorkspace(home, {enableHistorySearch:true});
    populatedTurn.tool.calls[1].input.file_path = join(workspace, 'storage.txt');
  }
  const provider = await messagesProvider(undefined, populatedTurn);
  let history, extensions;
  try {
    const shell = launchShell({ product, home, reference, environment: {
      DEEPSEEK_API_KEY: 'isolated-fixture-secret', DEEPSEEK_BASE_URL: provider.origin } });
    try {
      await navigateShell(page, await shell.ticket);
      await page.getByRole('button', { name: 'Continue', exact: true }).click();
      const editor = page.locator('[data-composer-input][contenteditable="true"]');
      const send = page.getByRole('button', { name: 'Send message', exact: true });
      const onboarding = page.getByRole('heading', { name: 'Get started' });
      await onboarding.or(editor).first().waitFor();
      if (await onboarding.isVisible()) await page.getByRole('button', { name: 'Close', exact: true }).click();
      const selected = page.locator('[data-row-key^="session:"][aria-selected="true"]');
      await selected.getByText('New Session', { exact: true }).waitFor();
      if (!measureTiming && !measureBlank) await privateDraft(editor, home);
      for (const [index, prompt] of prompts.entries()) {
        if (index === 0) {
          await sendReferenceSeed(editor, send, prompt);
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
      if (populated) {
        const id = await selected.getAttribute('data-row-key');
        extensions = await populate(page, editor, id.slice('session:'.length), provider);
      }
      if (extended) {
        const id = await selected.getAttribute('data-row-key');
        const sidebar_delta = await resizeSidebar(page);
        assert.equal(provider.requests.length, seedRequests);
        const schedule = await referenceReminder(page, id.slice('session:'.length));
        schedule.provider_requests = provider.requests.length - seedRequests;
        const {exerciseMarket} = await import('./market.mjs');
        const market = await exerciseMarket(page, 'reference');
        extensions = {sidebar_delta, remembered_denial:'one_time_only', schedule, market};
        await page.locator('[data-row-key=' + JSON.stringify(id) + ']').click();
        await page.getByText('Reviewed: ' + prompts.at(-1), {exact:true}).last().waitFor();
      }
      if (measureTiming) {
        const id = await selected.getAttribute('data-row-key');
        assert(id?.startsWith('session:'));
        const row = page.locator('[data-row-key=' + JSON.stringify(id) + ']');
        const sessionId = id.slice('session:'.length);
        history = await timeConversation(page, row, () => editor.waitFor(),
          (before, cursor) => referenceHistory(page, sessionId, before, cursor));
      }
      assert.equal(provider.requests.length, seedRequests + (extensions?.provider_requests ?? extensions?.schedule.provider_requests ?? 0), 'viewing saved history sent a model request');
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
    let market;
    if (extended) {
      market = await readReferenceMarket(reference, home);
      assert.equal(market.config.indexes.length, 2);
      assert(market.profile.bundles.includes(referenceMarketBundle));
    }
    sample(home, 'stopped', market);
    return { ...history, requests: provider.requests.length, request_labels: provider.requests, extensions };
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
