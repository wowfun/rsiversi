import {
  checkPreviewThemes, ensureHostEpoch, fixtureDefaultWorkspace, inspectToolData, openSidebarSettings,
  protocols, revealTool,
} from '../web-product/workbench-browser.mjs';
import { recordedCatalog } from './typed-contract.mjs';
import { chromium } from '../web-product/node_modules/playwright/index.mjs';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { writeFile } from 'node:fs/promises';
import { inspectBrowser } from './browser-guest.mjs';
import { probe } from './sandbox-probe.mjs';
import { acknowledgeDurableTurn, searchSavedTitle } from '../parity-bench/cold-turn.mjs';
import { measureMemoryFloor, measureWorkflowFloor } from '../parity-bench/workflow-floor.mjs';
import { join } from 'node:path';
import { execFile, execFileSync } from 'node:child_process';
import { promisify } from 'node:util';
import { fileURLToPath } from 'node:url';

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
            return (p === '/' || p.startsWith('/document/')) && location.hash === '' && Boolean(root?.children.length) && Boolean(document.querySelector('[data-composer-input], #prompt'));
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

const opts = JSON.parse(readFileSync(0, 'utf8'));
const { mode, cdp, report: reportDir, workspace, pickedDir, protocol, prompt: promptText,
  expected: expectedReply, session: sessionIdArg, origin: expectedOrigin } = opts;
const helloProbe = { protocol, operations: ['hello'] };

async function checkActionCard(page, reopened) {
  const action = reopened ? 'open-page' : 'create-page';
  await page.locator('[data-action="' + action + '"]').click();
  const view = page.locator('.rsi-card-page[data-placement="sidebar-right"]');
  await view.getByText('Check the seedlings.').waitFor();
  if (!await view.evaluate(el => el.contains(document.activeElement))) throw Error('Page did not receive focus');
  await page.screenshot({path:join(reportDir,reopened ? 'card-reopened.png' : 'card-created.png')});
  await page.keyboard.press('Escape');
  await page.locator('[data-action="open-page"]:focus').waitFor();
  if (reopened) {
    await page.locator('[data-action="undo-card"]').click();
    await page.locator('[data-action="create-page"]').waitFor();
    await page.screenshot({path:join(reportDir,'card-undone.png')});
  }
}
async function seedWorkspace(page, corpus, stop) {
  await sendText(page,corpus.seed);
  await page.getByText(corpus.answer,{exact:true}).last().waitFor();
  await stop.waitFor({state:'hidden'});
}

async function sendText(page, text) {
  const draft = page.locator('[data-composer-input]');
  await draft.fill(text);
  assert.equal(await draft.evaluate(el => el.value), text);
  await page.locator('[data-action="send-prompt"]').click();
}

async function heldPreview(page, corpus, stop) {
  await sendText(page,corpus.prompt);
  await page.getByText(corpus.waiting,{exact:true}).last().waitFor();
  await stop.waitFor();
  await page.locator('[data-action="open-inspector"]').click();
  await page.locator('#rsi-inspector .rsi-inspector-start [data-guide="files"]').click();
  await page.getByRole('button',{name:corpus.file,exact:true}).click();
  const text = await page.locator('.rsi-file-preview .rsi-inline-preview pre').textContent();
  if (text !== corpus.contents) throw Error('Opened preview differs from corpus');
}

async function releaseReply() {
  const released = await fetch(opts.releaseUrl, {method:'POST'});
  if (!released.ok) throw Error('Fixture provider failed to release the reply');
}

async function settle(page, corpus, stop) {
  if (!await stop.isVisible()) throw Error('Reply ended during sampling');
  if (await page.locator('.rsi-session-item[data-session-id]').count() !== 1) throw Error('Expected one conversation');
  await releaseReply();
  await page.getByText(corpus.released,{exact:false}).last().waitFor();
  await stop.waitFor({state:'hidden'});
}

const desktopView = page => page.evaluate(() => ({width:innerWidth,height:innerHeight,density:devicePixelRatio,
    locale:document.documentElement.lang,theme:document.documentElement.dataset.theme}));

async function memorySample(page, name) {
  const sampler = fileURLToPath(new URL('../process_memory.py', import.meta.url));
  const samples = JSON.parse(execFileSync(opts.python,
    [sampler, String(opts.browserPid), '--hosts', String(opts.hostPid ?? opts.browserPid)], {encoding:'utf8', windowsHide:true}));
  await page.screenshot({path:join(reportDir, name+'-desktop.png')});
  return {renderer:'WebView2',view:await desktopView(page),memory_samples:samples};
}

async function measureMemory(page) {
  const corpus = opts.activeCase;
  if (mode === 'memory-driver') {
    return measureMemoryFloor(page, corpus, releaseReply, () => memorySample(page, 'blank'));
  }
  const stop = page.locator('[data-action="stop-turn"]');
  const label = (await page.locator('[data-action="select-blank-workspace"]').textContent()).trim();
  if (corpus) {
    await seedWorkspace(page,corpus,stop);
    await heldPreview(page,corpus,stop);
  }
  const measured = await memorySample(page,mode);
  if (corpus) await settle(page,corpus,stop);
  return {...measured, workspace:label, ...(corpus && {active_workspace:corpus})};
}

async function coldWorkflow(page) {
  const corpus = opts.activeCase;
  const elapsed = () => performance.timeOrigin + performance.now() - opts.started;
  if (mode === 'cold-driver') {
    const times = await measureWorkflowFloor(page, corpus, releaseReply, elapsed);
    await page.screenshot({path:join(reportDir,'driver.png')});
    return {view:await desktopView(page), times};
  }
  const stop = page.locator('[data-action="stop-turn"]');
  if (mode === 'cold-seed') {
    await seedWorkspace(page,corpus,stop);
    const sessionId = await page.locator('.rsi-session-item[aria-current=page]').getAttribute('data-session-id');
    assert(sessionId);
    return {sessionId};
  }
  await page.locator('.rsi-session-item[data-session-id="'+sessionIdArg+'"]').click();
  await page.getByText(corpus.answer,{exact:true}).last().waitFor();
  if (mode === 'cold-reopen') {
    await page.getByText(corpus.prompt,{exact:true}).last().waitFor();
    await page.getByText(corpus.waiting,{exact:false}).last().waitFor();
    await page.getByText(corpus.released,{exact:false}).last().waitFor();
    await stop.waitFor({state:'hidden'});
    await page.screenshot({path:join(reportDir,'reopened.png')});
    return {reopened:true};
  }
  await searchSavedTitle(page, true, sessionIdArg, corpus.seed);
  await page.getByText(corpus.answer,{exact:true}).last().waitFor();
  await heldPreview(page,corpus,stop);
  await settle(page,corpus,stop);
  const times = {settled:elapsed()};
  const durable = await acknowledgeDurableTurn(page,true,sessionIdArg,corpus.prompt);
  times.durable = elapsed();
  await page.screenshot({path:join(reportDir,'settled.png')});
  return {renderer:'WebView2',view:await desktopView(page),times,durable};
}

async function checkChildFrame(page, src) {
  const iframe = await page.evaluateHandle((src) => {
    const frame = document.createElement('iframe');
    frame.setAttribute('sandbox', 'allow-scripts');
    frame.hidden = true;
    frame.src = src;
    document.body.appendChild(frame);
    return frame;
  }, src);
  try {
    const frame = await iframe.contentFrame();
    await frame.waitForURL(new URL(src, page.url()).href, { timeout: 10000 });
    const result = await frame.evaluate(probe, helloProbe);
    if (result.src !== src || !result.refused || result.raw.hello === 'accepted') {
      throw new Error('Child iframe bridge refusal failed: ' + src);
    }
    return result;
  } finally {
    await iframe.evaluate((frame) => frame.remove());
    await iframe.dispose();
  }
}

function dialog(kind, destination) {
  const script = fileURLToPath(new URL('native_bridge.py', import.meta.url));
  const args = [script, String(opts.browserPid), kind];
  if (destination) args.push(destination);
  return promisify(execFile)(opts.python, args, { timeout: 25000, windowsHide: true });
}

async function verifyGuestHistory(page, guest) {
  const ready = guest.url();
  const failed = new URL('/guest-disconnect', ready).href;
  await page.evaluate(() => {
    window.guestUpdates = [];
    addEventListener('rsi-browser', ({detail}) => window.guestUpdates.push(detail));
  });
  const visit = url => page.evaluate(value => {
    const input = document.querySelector('.rsi-browser-address');
    input.value = value;
    input.form.requestSubmit();
  }, url);
  const settled = (url, forward = false, failures = 0) => page.waitForFunction(({url, forward, failures, error}) =>
    document.querySelector('.rsi-browser-address').value === url &&
    document.querySelector('.rsi-browser-content').ariaBusy === 'false' &&
    document.querySelector('[data-browser-action=forward]').disabled === !forward &&
    document.querySelector('.rsi-browser-viewport').hidden === error &&
    document.querySelector('.rsi-browser-error').hidden === !error &&
    window.guestUpdates.filter(event => event.failed).length === failures,
  {url, forward, failures, error:url === failed}, {timeout:5000});

  await guest.evaluate(() => history.replaceState(null, '', '#notes'));
  await settled(ready + '#notes');
  await guest.evaluate(() => history.pushState(null, '', '#more'));
  await settled(ready + '#more');
  const nav = key => page.locator('[data-browser-action=' + key + ']').click();
  await nav('back');
  await settled(ready + '#notes', true);
  await nav('forward');
  await settled(ready + '#more');
  await guest.evaluate(() => history.back());
  await settled(ready + '#notes', true);
  await guest.evaluate(() => history.pushState(null, '', location.href));
  await settled(ready + '#notes');
  await guest.evaluate(() => location.hash = 'other');
  await settled(ready + '#other');

  const pending = new URL('/guest-pending', ready).href;
  const loading = () => page.waitForFunction(url =>
    window.guestUpdates.at(-1)?.busy && window.guestUpdates.at(-1).url === url, pending);
  // Stop the request in the calling page. A second Playwright evaluation
  // would wait for the pending navigation to complete first.
  const interrupt = async stop => {
    await guest.evaluate(stop => {
      setTimeout(() => {
        location.assign('/guest-pending');
        setTimeout(() => stop ? window.stop() : location.assign('/guest-ready?case=replaced'), 350);
      });
    }, stop);
    await loading();
  };
  await interrupt(true);
  await settled(ready + '#other');
  await interrupt(false);
  await settled(new URL('/guest-ready?case=replaced', ready).href);
  await visit(pending);
  await loading();
  await visit(failed);
  await settled(failed, false, 1);
  await nav('reload');
  await settled(failed, false, 2);
  await visit(ready);
  await settled(ready, false, 2);
  return page.evaluate(() => window.guestUpdates);
}

async function verifySession(page) {
  const hello = await page.evaluate(async (proto) => {
    try {
      const value = await window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'hello' } }));
      return { ok: true, value };
    } catch (error) {
      return { ok: false, error: String(error) };
    }
  }, protocol);
  if (!hello.ok) throw new Error(`Desktop bridge hello failed: ${JSON.stringify(hello)}`);

  if (opts.nativeBrowser) {
    await page.locator('[data-composer-input]:visible').press('Control+t');
    await page.locator(".rsi-browser-address").waitFor();
    const observed = await page.evaluate(inspectBrowser, {protocol, port:opts.nativeBrowser});
    const guest = browser.contexts().flatMap(ctx => ctx.pages()).find(p => p.url().includes('/guest-ready?'));
    assert(guest, 'Expected the visible native WebView2 guest');
    await guest.getByRole('heading',{name:'Sample workspace'}).waitFor();
    const viewport = await page.locator('.rsi-browser-viewport').evaluate(el => {
      const rect = el.getBoundingClientRect(), scale = devicePixelRatio;
      const x = Math.ceil(rect.left*scale), y = Math.ceil(rect.top*scale);
      return [x, y, Math.floor(rect.right*scale)-x, Math.floor(rect.bottom*scale)-y];
    });
    const hit = async (visible, focus) =>
      JSON.parse((await dialog('browser',JSON.stringify([viewport,visible,focus]))).stdout);
    observed.viewport = [await hit(true)];
    await guest.screenshot({path:join(reportDir,'browser-child.png')});
    for (let i = 0; i < 3; i++) await guest.getByLabel('Popup policy check').click();
    await page.waitForFunction(()=>window.popupHints.length > 0);
    observed.popupHints = await page.evaluate(()=>window.popupHints);
    assert.deepEqual(observed.popupHints,[`http://127.0.0.1:${opts.nativeBrowser}/guest-page?case=popup`]);
    await page.screenshot({path:join(reportDir,'browser-workbench.png')});
    observed.history = await verifyGuestHistory(page, guest);
    await guest.evaluate(() => document.querySelector('a').remove());
    // DOM clicks in the main document must not themselves transfer native focus.
    for (const action of ['permission-options','open-settings']) {
      observed.viewport.push(await hit(true,'guest'));
      await page.evaluate(key => document.querySelector('[data-action="' + key + '"]').click(), action);
      observed.viewport.push(await hit(false,'main'));
      const close = action === 'open-settings' ? 'close-settings' : action;
      await page.locator('[data-action="' + close + '"]').click();
    }
    observed.viewport.push(await hit(true,'guest'));
    await page.evaluate(() => document.querySelector('[data-close-browser-tab]').click());
    observed.viewport.push(await hit(false,'main'));
    await writeFile(join(reportDir,'browser-guest.json'), JSON.stringify(observed, null, 2));
    await page.locator('[data-action="close-inspector"]').waitFor({state:'hidden'});
  }
  const rawHello = (await page.evaluate(probe, helloProbe)).raw.hello;
  if (rawHello !== 'restricted') throw new Error('Expected native document capability refusal, got ' + rawHello);
  const iframeRefusal = await Promise.all(['/preview-local.html', '/plugin-sandbox.html'].map(
    (src) => checkChildFrame(page, src),
  ));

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

  const waitForReply = async () => {
    const waitMs = opts.live && mode === 'first' ? 360000 : 45000;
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
  };
  async function openTool(name) {
    const tool = await revealTool(page, name);
    await tool.locator(':scope > summary').press('Enter');
    return tool;
  }

  async function inspectReminder(reopened) {
    const action = name => page.locator('[data-action="' + name + '"]');
    const row = action('select-reminder');
    const form = page.locator('aside .rsi-schedule-editor');
    const field = name => form.locator('[name="' + name + '"]');
    const title = 'Release notes', before = 'Read release notes', after = 'Check release notes';
    const toggle = async () => {
      await action('toggle-reminder').click();
      await page.locator('#rsi-reminder-detail').waitFor({state:'hidden'});
    };
    const select = async task => {
      await row.getByText(title, {exact:true}).click();
      await form.waitFor();
      assert.deepEqual(await form.evaluate(el => {
        const {title,task,delivery,destination,frequency,minutes} = el.elements;
        return [title.value,task.value,delivery.value,!!destination,frequency.value,minutes.valueAsNumber];
      }), [title, task, 'linked', false, 'interval', 60]);
      await action('open-reminder-session').waitFor();
    };
    await action('open-schedules').click();
    if (!reopened) {
      await action('create-reminder').click();
      await field('title').fill(title);
      await field('task').fill(before);
      await field('delivery').selectOption('linked');
      await field('destination').selectOption(sessionId);
      await field('frequency').selectOption('interval');
      await page.screenshot({path:join(reportDir, 'reminder-editor.png')});
      await action('save-reminder').click();
      await select(before);
      await field('task').fill(after);
      await action('save-reminder').click();
      await page.locator('#rsi-selected-reminder:focus').waitFor();
      assert.equal(await field('task').inputValue(), after);
      await toggle();
    }
    await action('filter-paused').click();
    await page.locator('.rsi-schedule-search-tools input').fill(sessionId);
    await select(after);
    await row.getByText(/Scheduled for |原定 /).waitFor();
    await page.screenshot({path:join(reportDir, reopened ? 'reminder-reopened.png' : 'reminder-paused.png')});
    if (reopened) {
      await action('clear-reminder-search').click();
      await toggle();
      await action('filter-active').click();
      await select(after);
      await action('reminder-actions').click();
      await action('delete-reminder').click();
      await action('confirm-delete-reminder').click();
      await action('create-reminder').waitFor();
      await action('close-schedules').click();
    } else {
      await action('open-reminder-session').click();
      await page.locator('.rsi-session-item[aria-current=page][data-session-id="'+sessionId+'"]').waitFor();
    }
  }

  async function inspectTasks() {
    const zh = await page.evaluate(() => document.documentElement.lang.startsWith('zh'));
    const release = async step => {
      const response = await fetch(opts.tasks.release + step, {method:'POST'});
      assert.equal(response.status, 204);
    };
    const screenshot = name => page.screenshot({path:join(reportDir, 'tasks-' + name + '.png')});
    const gate = step => page.locator('.rsi-entry-assistant').filter({hasText:'Native gate ' + step + '.'}).waitFor();
    const tool = await openTool('write');
    const pre = tool.locator('.rsi-tool-output pre');
    await pre.scrollIntoViewIfNeeded();
    const diff = await pre.evaluate(el => {
      const r = el.getBoundingClientRect();
      return {text:el.textContent, visible:r.left >= 0 && r.top >= 0 && r.right <= innerWidth &&
        r.bottom <= innerHeight && el.scrollWidth <= el.clientWidth + 1,
        centerHit:el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2))};
    });
    await screenshot('write');
    await tool.locator(':scope > summary').press('Enter');
    const prompt = page.locator('[data-composer-input]');
    await prompt.fill('/goal');
    await page.getByRole('option', {name:/\/goal\b/}).click();
    const goal = page.locator('[data-goal-bar]');
    const control = (en, cn) => goal.getByRole('button', {name:zh ? cn : en, exact:true}).click();
    const rounds = goal.getByRole('spinbutton');
    await rounds.fill('3');
    assert.equal(await rounds.inputValue(), '3');
    await goal.getByRole('textbox').fill(opts.tasks.goal);
    await control('Start goal', '启动目标');
    await gate('pause');
    await control('Pause', '暂停');
    await goal.getByText(zh ? '目标已暂停' : 'Paused goal', {exact:true}).waitFor();
    await release('pause');
    await waitForReply();
    await screenshot('paused');
    await control('Resume', '恢复');
    await gate('clear');
    await control('Clear goal', '清除目标');
    await goal.waitFor({state:'detached'});
    await release('clear');
    await waitForReply();
    await screenshot('cleared');

    const badge = page.locator('[data-action="open-session-jobs"]');
    const jobs = page.locator('[data-section="background-jobs"]');
    for (const step of ['stop', 'finish']) {
      await prompt.fill('Native background job ' + step);
      await page.locator('[data-action="send-prompt"]').click();
      await gate(step);
      await badge.click();
      assert(await jobs.evaluate(el => document.activeElement === el));
      await jobs.locator('button.rsi-job-heading').filter({hasText:zh ? '运行中' : 'Running'}).click();
      await jobs.locator('pre').filter({hasText:'job-ready'}).waitFor();
      await screenshot(step + '-running');
      if (step === 'stop') {
        await jobs.locator('.rsi-job-stop').click();
        await jobs.locator('.rsi-job-stop[data-armed]').click();
      } else await writeFile(join(workspace, 'job-release'), '');
      await badge.waitFor({state:'hidden'});
      const finished = jobs.locator('details');
      if (!await finished.evaluate(el => el.open)) await finished.locator('summary').click();
      const status = step === 'stop' ? (zh ? '已取消' : 'Cancelled') : (zh ? '已完成' : 'Completed');
      await finished.getByText(status, {exact:true}).waitFor();
      if (step === 'finish') await finished.locator('pre').filter({hasText:'job-done'}).waitFor();
      await screenshot(step + '-terminal');
      await release(step);
      const receipts = page.locator('.rsi-entry-assistant').filter({hasText:'Desktop conversation verified.'});
      await receipts.nth(step === 'stop' ? 0 : 1).waitFor();
      await waitForReply();
    }
    return diff;
  }

  let tasks;
  const typed = {};
  async function inspectTool(phase) {
    const tool = await openTool('host_profile');
    await tool.locator('.rsi-tool-preview').waitFor();
    await inspectToolData(page, tool);
    typed[phase] = await page.evaluate(recordedCatalog, {
      protocol:protocols.session, epoch:await ensureHostEpoch(page), target:sessionId,
    });
    await page.screenshot({path:join(reportDir, 'typed-recorded-' + phase + '.png')});
    await page.locator('[data-view-mode=chat]').click();
    await page.locator('[data-view-mode=chat][aria-selected=true]').waitFor();
  }

  let ptc;
  async function inspectPtc(phase) {
    const tool = await openTool('run_code');
    const output = tool.locator(':scope > div .rsi-tool-output');
    await output.scrollIntoViewIfNeeded();
    ptc = await output.evaluate(el => ({
      locale: document.documentElement.lang,
      result: el.innerText,
      fits: [el, document.documentElement].every(node => node.scrollWidth <= node.clientWidth + 1),
    }));
    await page.screenshot({path: join(reportDir, `ptc-result-${phase}.png`)});
    await tool.locator(':scope > summary').press('Enter');
  }

  const approval = page.locator('.rsi-interaction-card[data-approval-id]');
  const approve = card => card.locator('[data-action="approve-tool"]').click();

  async function answerQuestion({question, prompt, command, shell}) {
    await approve(approval.filter({hasText:'ask_user'}));
    const card = page.locator('form.rsi-interaction-card[data-question-id]');
    const input = card.getByLabel(question, {exact:true});
    await input.waitFor();
    await card.getByRole('button', {name:'Teal', exact:true}).click();
    assert.equal(await input.inputValue(), 'Teal');
    assert.equal(await card.getByRole('button', {pressed:true}).textContent(), 'Teal');
    await page.screenshot({path:join(reportDir, 'attention-native-question.png')});
    await card.locator('button[type="submit"]').click();
    await waitForReply();
    await page.locator('[data-composer-input]').fill(prompt);
    await page.locator('[data-action="send-prompt"]').click();
    const prepared = approval.filter({hasText:shell});
    assert.equal(await prepared.locator('pre.rsi-terminal-command').textContent(), command);
    await page.screenshot({path:join(reportDir, 'attention-native-approval.png')});
    await approve(prepared);
    await page.locator('.rsi-entry-assistant').filter({hasText:expectedReply}).nth(1).waitFor();
    await page.locator('.rsi-interaction-card').waitFor({state:'detached'});
  }

  async function reopenConversation() {
    await page.locator('.rsi-workspace-group').first().waitFor();
    for (const group of await page.locator('[data-action="toggle-workspace"][aria-expanded="false"]').all()) {
      await group.click();
    }
    await page.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
    await page.waitForFunction(text => {
      if ([...document.querySelectorAll('.rsi-entry-user .rsi-entry-body')].some(el => el.textContent.includes(text))) return true;
      const earlier = document.querySelector('[data-action=earlier-history][aria-disabled=false]');
      if (earlier?.checkVisibility()) earlier.click();
      return false;
    }, promptText);
    await waitForReply();
  }

  let sessionId = sessionIdArg;
  let sandboxSlice = null;
  let clipboard = null;
  if (mode === 'first') {
    await page.locator('[data-action="add-workspace"]').click();
    const firstPicker = page.locator('.rsi-workspace-picker');
    await firstPicker.locator('.rsi-dir-edit-zone:not([disabled])').click();
    const firstPathInput = firstPicker.locator('input[name="directory"]');
    await firstPathInput.fill(workspace);
    await firstPathInput.press('Enter');
    await firstPathInput.waitFor({ state: 'detached', timeout: 20000 });
    await firstPicker.locator('.rsi-dir-footer-action.rsi-btn-primary:not([disabled])').click();
    await firstPicker.waitFor({ state: 'detached', timeout: 20000 });

    if (opts.chatImport) {
      await openSidebarSettings(page);
      const row = page.locator('.rsi-chat-import');
      await row.locator('[data-action="open-chat-import"]').click();
      await row.locator('input[type=file]').setInputFiles({
        name: 'export.zip', mimeType: 'application/zip', buffer: Buffer.from(opts.chatImport, 'base64'),
      });
      await row.locator('[data-action="import-chat"]').click();
      const complete = /^(?:Import complete\. Saved 1 · Skipped 0|已导入 1 个对话，跳过 0 个。)$/;
      await row.getByRole('status').filter({hasText: complete}).waitFor();
      await page.locator('.rsi-session-item').filter({hasText: 'Desktop archive'}).waitFor();
      await page.screenshot({path: join(reportDir, 'chat-import.png')});
      await page.keyboard.press('Escape');
      await row.getByRole('dialog').waitFor({state:'hidden'});
      await page.locator('[data-action="close-settings"]').click();
    }
    await page.locator('[data-action="new-session"]').click();
    const selected = page.locator('.rsi-session-item.is-active[data-session-id]');
    await selected.waitFor();
    if (opts.ime) {
      const {checkIme} = await import('./windows-ime.mjs');
      await checkIme(page, workspace, reportDir);
    }

    await page.locator('[data-composer-input]').fill(promptText);
    await page.locator('[data-action="send-prompt"]').click();
    if (opts.typedResults) {
      await approve(approval.filter({hasText:'host_profile'}));
    } else if (opts.attention) {
      await answerQuestion(opts.attention);
    } else if (opts.ptc) {
      const run = approval.filter({hasText:'run_code'});
      await run.or(page.locator('.rsi-entry-assistant').filter({hasText:expectedReply})).first().waitFor();
      if (await run.isVisible()) await approve(run);
    }
    await waitForReply();
    sessionId = await selected.getAttribute('data-session-id');
    if (opts.tasks) {
      tasks = await inspectTasks();
      await inspectReminder(false);
    }
    if (opts.ptc) await inspectPtc('first');
    if (opts.typedResults) {
      await inspectTool('first');
      await page.reload();
      await reopenConversation();
      await inspectTool('reload');
    }
    await page.screenshot({ path: join(reportDir, 'conversation.png') });
    if (opts.export) {
      for (const target of [null, join(reportDir, 'native-export.md')]) {
        await page.locator('[data-action="conversation-actions"]').click();
        await page.locator('[data-action="export-markdown"]').click();
        await dialog('export', target);
      }
      if (await page.locator('.rsi-error-banner:visible').count()) throw new Error('Native export failed');
    }
    if (opts.clipboard) {
      const clipImg = await page.evaluate(async (proto) => {
        try {
          const value = await window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'read_clipboard_image' } }));
          return { ok: true, value };
        } catch (error) {
          return { ok: false, error: String(error) };
        }
      }, protocol);
      if (!clipImg.ok || !clipImg.value || clipImg.value.media_type !== 'image/png' || clipImg.value.width !== 2 || clipImg.value.height !== 2) {
        throw new Error('Expected the seeded 2x2 clipboard PNG');
      }
      const pngBytes = Buffer.from(clipImg.value.base64, 'base64');
      if (pngBytes.subarray(0, 8).compare(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) !== 0) {
        throw new Error('read_clipboard_image did not return valid PNG magic bytes');
      }
      clipboard = { pngBytes: pngBytes.length, width: clipImg.value.width, height: clipImg.value.height };
    }
    if (opts.actionCards) await checkActionCard(page,false);
    if (opts.sandboxSlice) {
      await page.locator('[data-action="open-plugins"]').click();
      await page.locator('[data-plugin-tab="workspace"]').click();
      await page.locator('[data-action="approve-workspace-plugin-sandbox-probe"]').waitFor({ timeout: 20000 });
      await page.locator('[data-action="approve-workspace-plugin-sandbox-probe"]').click();
      try {
        await page.locator('[data-action="disable-workspace-plugin-sandbox-probe"]').waitFor({ timeout: 20000 });
      } catch (err) {
        const notice = await page.locator('.rsi-plugin-notice').textContent().catch(() => '');
        throw new Error(`Workspace plugin approve failed (notice=${JSON.stringify(notice)}): ${err.message}`);
      }
      await page.locator('[data-action="close-plugins"]').click();
      await page.locator('iframe.rsi-sandbox-frame[data-sandbox-ready="true"]').waitFor({ timeout: 20000 });
      await page.waitForFunction(
        () => (document.querySelector('[data-composer-input]')?.value || '').startsWith('SANDBOX_PROBE:'),
        undefined,
        { timeout: 20000 },
      );
      const probeRaw = await page.evaluate(() =>
        (document.querySelector('[data-composer-input]')?.value || '').slice('SANDBOX_PROBE:'.length),
      );
      const probeReport = JSON.parse(probeRaw);
      if (!probeReport.refused || Object.values(probeReport.raw).includes('accepted')) {
        throw new Error('Workspace plugin gained native access');
      }
      if (!(await page.locator('#rsi-inspector').isVisible())) {
        await page.locator('[data-action="open-inspector"]').click();
      }
      const filesTab = page.locator('#rsi-inspector [data-dock-strip-tab="files"]');
      if ((await filesTab.count()) > 0) {
        await filesTab.click();
      } else {
        if (!(await page.locator('#rsi-inspector .rsi-inspector-start').isVisible())) {
          await page.locator('#rsi-inspector [data-dock-action="add-tab"]').click();
        }
        await page.locator('#rsi-inspector .rsi-inspector-start [data-guide="files"]').click();
      }
      const previewBtn = page.locator('.rsi-file-preview button[value]').filter({ hasText: 'preview-slice.txt' });
      await previewBtn.waitFor({ timeout: 20000 });
      await previewBtn.click();
      const previewText = await page.locator('.rsi-file-preview .rsi-inline-preview pre').textContent({ timeout: 20000 });
      if (previewText !== 'Lazy preview slice verified.\n') {
        throw new Error(`Unexpected lazy preview content: ${JSON.stringify(previewText)}`);
      }
      const colors = await checkPreviewThemes(page, reportDir, !process.env.SSH_CONNECTION && !process.env.SSH_TTY);
      await writeFile(join(workspace, 'preview-probe.html'), '<!doctype html><h1>Probe</h1>\n', 'utf8');
      await page.locator('.rsi-file-preview:visible > header > button:last-child').click();
      const htmlBtn = page.locator('.rsi-file-preview button[value]').filter({ hasText: 'preview-probe.html' });
      await htmlBtn.waitFor({ timeout: 20000 });
      await htmlBtn.click();
      const preview = await page.locator('.rsi-file-preview iframe:visible').elementHandle();
      const previewReport = await (await preview.contentFrame()).evaluate(probe, helloProbe);
      if (!previewReport.refused || previewReport.raw.hello === 'accepted') {
        throw new Error('Lazy preview iframe exposed native bridge');
      }
      await writeFile(
        join(workspace, '.rsi', 'plugins', 'sandbox-probe', 'index.js'),
        'export async function render() { /* tampered */ }\n',
        'utf8',
      );
      await page.locator('[data-action="open-plugins"]').click();
      await page.locator('[data-plugin-tab="workspace"]').click();
      await page.locator('[data-action="approve-workspace-plugin-sandbox-probe"]').waitFor({ timeout: 20000 });
      await page.locator('[data-action="close-plugins"]').click();
      await page.waitForFunction(
        () => document.querySelectorAll('iframe.rsi-sandbox-frame').length === 0,
        undefined,
        { timeout: 20000 },
      );
      const focusConnected = await page.evaluate(() => Boolean(document.activeElement && document.activeElement.isConnected));
      if (!focusConnected) throw new Error('Focus left disconnected after sandbox revocation');

      // Native Desktop bridge top-frame proof (pick_directory cancel+select, titlebar avoidance, file drop).
      const [, pickCancel] = await Promise.all([dialog('folder'), page.evaluate(async (proto) => {
        try {
          const value = await window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'pick_directory' } }));
          return { ok: true, value };
        } catch (error) {
          return { ok: false, error: String(error) };
        }
      }, protocol)]);
      if (!pickCancel.ok || pickCancel.value?.path !== null) {
        throw new Error(`Expected pick_directory cancel to return {path:null}, got ${JSON.stringify(pickCancel)}`);
      }

      await page.locator('[data-action="add-workspace"]').click();
      const picker = page.locator('.rsi-workspace-picker');
      await picker.locator('.rsi-dir-edit-zone:not([disabled])').click();
      const pathInput = picker.locator('input[name="directory"]');
      await pathInput.fill(workspace);
      await pathInput.press('Enter');
      await pathInput.waitFor({ state: 'detached', timeout: 15000 });
      await picker.getByRole('button', { name: 'picked-dir', exact:true }).waitFor({ timeout:15000 });
      await Promise.all([
        dialog('folder', pickedDir),
        page.locator('[data-action="pick-native-directory"]').click(),
      ]);
      await page.waitForFunction(
        (expected) => {
          const val = document.querySelector('.rsi-workspace-picker .rsi-dir-crumb[aria-current="location"]')?.title || '';
          return val.replace(/\\/g, '/').toLowerCase() === expected.replace(/\\/g, '/').toLowerCase();
        },
        pickedDir,
        { timeout: 25000 },
      );
      const pickedActual = await picker.locator('.rsi-dir-crumb[aria-current="location"]').getAttribute('title');
      assert.equal(await picker.locator(`.rsi-directory-list[aria-label=${JSON.stringify(pickedActual)}] button.rsi-dir-row`).count(), 0);
      await page.keyboard.press('Escape');
      await page.locator('.rsi-workspace-picker').waitFor({ state: 'detached', timeout: 10000 });

      const bar = page.locator('.rsi-window-bar[data-rsi-drag-region="deep"]');
      const zh = await page.evaluate(() => document.documentElement.lang.startsWith('zh'));
      const application = bar.getByRole('menuitem', {name:zh ? '应用' : 'Application', exact:true});
      await Promise.all([dialog('application'), application.press('Enter')]);
      await page.waitForFunction(() => document.querySelector('[data-action="application-menu"][aria-expanded="false"]'));
      assert(await application.evaluate(b => document.activeElement === b));
      const input = page.locator('[data-composer-input]');
      await input.fill('Native edit selection');
      await input.evaluate(el => el.setSelectionRange(1, 6));
      const edit = bar.getByRole('menuitem', {name:zh ? '编辑' : 'Edit', exact:true});
      await Promise.all([dialog('edit'), edit.click()]);
      await page.waitForFunction(() => document.querySelector('.rsi-window-bar [role="menubar"] [aria-expanded="true"]') === null);
      assert.deepEqual(await input.evaluate(el =>
        [document.activeElement === el, el.selection()]), [true, {start:1, end:6}]);
      await page.locator('[data-action="conversation-actions"]').click();
      await page.locator('.rsi-topbar :popover-open').waitFor({ state: 'visible', timeout: 10000 });
      await page.keyboard.press('Escape');

      await page.evaluate((filePath) => {
        const input = document.querySelector('[data-composer-input]');
        if (input) {
          input.value = '';
          input.dispatchEvent(new Event('input', { bubbles: true }));
        }
        window.dispatchEvent(new CustomEvent('rsi-native-file-drop', {
          detail: {
            phase: 'drop',
            position: { x: 120, y: 120 },
            entries: [{ path: filePath, name: 'preview-slice.txt', is_directory: false }],
          },
        }));
      }, join(workspace, 'preview-slice.txt'));
      const droppedMention = await page.locator('[data-composer-input]').evaluate(el => el.value);
      if (!droppedMention.includes('@preview-slice.txt')) {
        throw new Error(`Expected @preview-slice.txt mention after native file drop, got ${JSON.stringify(droppedMention)}`);
      }

      sandboxSlice = {
        sandboxMountedAndPrefilled: true,
        bridgeRefusedInSandbox: true,
        probeReport,
        previewReport, colors,
        tamperRevokedApprovalAndUnmounted: true,
        focusConnectedAfterRevocation: focusConnected,
        nativeBridge: {
          editMenuDismissed: true,
          protocolVersion: protocol.version,
          pickDirectoryCancelled: true,
          pickDirectorySelected: pickedActual,
          previousListingCleared: true,
          titlebarDragRegionDeep: true,
          titlebarInteractiveAvoided: true,
          nativeFileDropMention: droppedMention.trim(),
        },
      };
    }
    if (opts.restart) {
      await page.keyboard.press('Control+Slash');
      await page.locator('[data-shortcut="search-history"]').click();
      await page.keyboard.press('Control+Alt+KeyY');
      await page.locator('[data-reset-shortcut="search-history"]').waitFor();
      await page.keyboard.press('Escape');
    }
  } else if (mode === 'reopen') {
    if (expectedOrigin && origin !== expectedOrigin) {
      throw new Error(`Origin changed across Desktop restart: ${origin} !== ${expectedOrigin}`);
    }
    await reopenConversation();
    if (opts.tasks) await inspectReminder(true);
    if (opts.chatImport) await page.locator('.rsi-session-item').filter({hasText: 'Desktop archive'}).waitFor();
    if (opts.typedResults) await inspectTool('restart');
    if (opts.ptc) await inspectPtc('restart');
    await page.screenshot({ path: join(reportDir, 'restarted.png') });
    if (opts.actionCards) await checkActionCard(page,true);
    await page.keyboard.press('Control+Alt+KeyY');
    await page.waitForFunction(() => {
      const field = document.querySelector('.rsi-history-search [role="searchbox"]:focus');
      if (!field) return false;
      const { x, y, width, height } = field.getBoundingClientRect();
      return document.elementFromPoint(x + width / 2, y + height / 2) === field;
    }, undefined, { timeout: 10000 });
    await page.screenshot({ path: join(reportDir, 'restored-shortcut.png') });
    await page.keyboard.press('Escape');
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

  return {
    ok: true,
    mode,
    origin,
    sessionId,
    hello,
    rawHello,
    iframeRefusal,
    retired,
    geometry,
    negotiated,
    ...(opts.typedResults && {typed}),
    ...(opts.ptc && {ptc}),
    ...(tasks && {tasks}),
    sandboxSlice,
    clipboard,
    ...(mode === 'reopen' && { savedText: true, savedReply: true, searchShortcut: 'Mod+Alt+KeyY' }),
  };
}

const browser = await connectWithRetry(cdp);
try {
  const page = await findWorkbenchPage(browser);
  if (['first', 'idle', 'active', 'cold-seed'].includes(mode)) {
    await fixtureDefaultWorkspace(page, opts.home);
  }
  const summary = mode.startsWith('cold-') ? await coldWorkflow(page) : ['idle', 'active', 'memory-driver'].includes(mode) ? await measureMemory(page) : await verifySession(page);
  if (mode.endsWith('-driver')) {
    // The blank page has no workbench to participate in the native close handshake.
    await page.evaluate(async protocol => {
      const invoke = operation => window.__RSI_DESKTOP_INVOKE__(JSON.stringify({protocol, operation}));
      window.addEventListener('rsi-native-close', event => {
        void invoke({kind:'close', attempt:event.detail, ready:true});
      }, {once:true});
      await invoke({kind:'hello'});
    }, protocol);
  }
  await page.evaluate((proto) => {
    setTimeout(() => {
      window.__RSI_DESKTOP_INVOKE__(JSON.stringify({ protocol: proto, operation: { kind: 'request_close' } }));
    }, 0);
  }, protocol);

  process.stdout.write(JSON.stringify(summary) + '\n');
} finally {
  await browser.close().catch(() => {});
}
