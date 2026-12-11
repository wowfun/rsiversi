import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { createConnection } from 'node:net';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { startService, waitUntil } from '../web-product/service.mjs';
import { liveTurnTerminal } from '../web-product/evidence.mjs';
import { chooseConversationAction, launchBrowserOptions, readSessionHistory, registerWorkspace, waitForWorkbench } from '../web-product/workbench-browser.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { instrumentBrowserOperations } from './browser-operations.mjs';
import { fillReferenceSeed } from './idle-workbench.mjs';
import { launchShell, configureReferenceWorkspace } from './shell-process.mjs';
import { browserPid, pageHeapBytes, workbenchPageOptions } from './browser-memory.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
const seed = 'Storage corpus turn 42';
const savedAnswer = 'The workspace keeps this conversation separate from the other pane.';
const prompt = 'UI Goal hold for workspace preview';
const file = 'workflow-preview.txt';
const contents = 'Paired workflow preview text.\n';
const times = {};
const operations = process.argv.includes('--browser-operations') ? {} : null;
const measuringMemory = process.argv.includes('--active-web-memory');
let memory;
let probe;
let service, provider, shell, browser, page, session, workspace, started;
let phase = 'preparation';

async function openBrowser(ticket) {
  browser = await chromium.launch(launchBrowserOptions());
  page = await browser.newPage(workbenchPageOptions);
  if (operations && phase === 'auth') {
    await page.addInitScript(instrumentBrowserOperations);
    probe = await page.context().newCDPSession(page);
  }
  await page.goto(ticket, {waitUntil:'domcontentloaded'}).catch(e => { throw Error('Workbench navigation failed (' + e.name + ')'); });
  if (native) {
    await waitForWorkbench(page);
  } else {
    const consent = page.getByRole('button', {name:'Continue',exact:true});
    const intro = page.getByRole('heading', {name:'Get started'});
    await consent.or(intro).or(editor()).first().waitFor();
    if (await consent.isVisible()) await consent.click();
    await intro.or(editor()).first().waitFor();
    if (await intro.isVisible()) await page.getByRole('button', {name:'Close',exact:true}).click();
    await editor().waitFor();
  }
}

function editor() { return page.locator(native ? 'textarea[name="prompt"]' : '[data-composer-input][contenteditable="true"]'); }
function stop() {
  return native ? page.locator('[data-action="stop-turn"]') : page.getByRole('button',{name:'Stop generating',exact:true});
}
async function submit(text) {
  const input = editor();
  const send = native ? page.locator('[data-action="send-prompt"]') : page.getByRole('button',{name:'Send message',exact:true});
  const before = provider ? provider.requests.length : 0;
  if (!native && text === seed) await fillReferenceSeed(input, send, text);
  else await input.fill(text);
  await send.click();
  if (!native && text === seed && provider) {
    // Reference's async Lexical draft hydration can clear the composer before click on untimed seed submit.
    const deadline = performance.now() + 8000;
    while (provider.requests.length === before && performance.now() < deadline) {
      await page.waitForTimeout(1000);
      if (provider.requests.length > before) break;
      if (await stop().isVisible().catch(() => false)) break;
      if (await page.getByText(text, { exact: true }).count().catch(() => 0) > 0) break;
      const value = (await input.innerText().catch(() => '')).trim();
      if (!value) {
        await fillReferenceSeed(input, send, text);
        await send.click();
      }
    }
  }
}
async function mark(stage) {
  if (!operations) {
    times[stage] = performance.now() - started;
  } else if (probe) {
    const {result, exceptionDetails} = await probe.send('Runtime.evaluate', {
      expression: 'window.__rsiBenchmarkReadCalls()', returnByValue:true,
    });
    assert(!exceptionDetails && result.value, 'browser operation counters must be available');
    operations[stage] = result.value;
  }
}
const launchReference = () => launchShell({ product, home, reference,
  environment: {DEEPSEEK_API_KEY:'isolated-fixture-secret', DEEPSEEK_BASE_URL:provider.origin} });

async function verifyListenerStopped(ticket) {
  const {hostname, port} = new URL(ticket);
  const outcome = await new Promise(resolve => {
    const socket = createConnection({host:hostname, port:Number(port)});
    socket.once('error', error => resolve(error.code));
    socket.once('connect', () => { socket.destroy(); resolve('listening'); });
  });
  assert.equal(outcome, 'ECONNREFUSED', 'the seed listener must close before the measured launch');
}

async function restartProduct(beginTiming = false) {
  await browser.close();
  browser = page = undefined;
  if (native) {
    await service.restart(async () => {
      assert.equal(service.run(['host','status']).stdout.trim(), 'stopped');
      await verifyListenerStopped(service.launchUrl);
      if (beginTiming) started = performance.now();
    });
    return service.launchUrl;
  }
  await shell.close();
  await verifyListenerStopped(await shell.ticket);
  shell = launchReference();
  if (beginTiming) started = shell.started;
  return shell.ticket;
}

async function acknowledgeDurableTurn() {
  if (native) {
    let sequence;
    await waitUntil(async () => {
      const history = await readSessionHistory(page, session);
      const facts = history.facts.map(fact => ({...(fact.body ?? fact), seq:fact.seq}));
      const terminal = liveTurnTerminal(facts, prompt, 0);
      if (!terminal) return false;
      assert.equal(terminal.outcome.status, 'completed');
      assert(terminal.seq <= history.durable_seq);
      sequence = terminal.seq;
      return true;
    }, 'durable terminal for the submitted turn');
    return {source:'session/history', terminal_seq:sequence};
  }
  assert(session.startsWith('session:'));
  const acknowledgement = await page.evaluate(async id => {
    const url = new URL('api/session.export', document.baseURI);
    url.searchParams.set('sessionId', id);
    url.searchParams.set('includeDescendants', 'false');
    const response = await fetch(url, {method:'HEAD'});
    return {status:response.status, type:response.headers.get('content-type')};
  }, session.slice('session:'.length));
  assert.equal(acknowledgement.status, 200);
  assert.equal(acknowledgement.type, 'application/zip');
  return {source:'session.export', ...acknowledgement};
}

await mkdir(report,{recursive:true});
try {
  if (native) {
    service = await startService({binary, assets, report, localWeb:true});
    provider = service.provider;
    workspace = service.workspace;
    await openBrowser(service.launchUrl);
    const target = await registerWorkspace(page,workspace);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('[data-action="select-workspace"][data-workspace-id="' + target.id + '"]').click();
  } else {
    workspace = await configureReferenceWorkspace(home);
    provider = await messagesProvider(prompt);
    shell = launchReference();
    await openBrowser(await shell.ticket);
    await page.locator('[data-row-key^="session:"][aria-selected="true"]').getByText('New Session',{exact:true}).waitFor();
  }
  await writeFile(join(workspace,file),contents,{flag:'wx'});
  await submit(seed);
  await page.getByText(savedAnswer,{exact:true}).last().waitFor();
  await stop().waitFor({state:'hidden'});
  const activeRow = page.locator(native ? '[data-session-id][aria-current="page"]' : '[data-row-key^="session:"][aria-selected="true"]');
  const attribute = native ? 'data-session-id' : 'data-row-key';
  session = await activeRow.getAttribute(attribute);
  assert(session);
  const seedRequests = provider.requests.length;
  const promptOf = request => typeof request === 'string' ? request : request.prompt;
  assert.equal(provider.requests.filter(request => promptOf(request) === seed).length, 1);
  phase = 'launch';
  const ticket = await restartProduct(true);
  await mark('launch_link');
  phase = 'auth';
  await openBrowser(ticket);
  await mark('authenticated_workbench');
  const row = page.locator('['+attribute+'='+JSON.stringify(session)+']');
  phase = 'open';
  await row.click();
  await page.getByText(savedAnswer,{exact:true}).last().waitFor();
  await mark('opened');
  phase = 'search';
  if (native && process.platform === 'linux') {
    await page.locator('[data-action="search-history"]').click();
  } else {
    await editor().focus();
    await page.keyboard.press('Control+Alt+k');
  }
  const search = native ? page.locator('dialog.rsi-history-search').getByRole('searchbox') : page.getByPlaceholder('Search session names');
  await search.fill(seed);
  const result = native ? page.locator('dialog.rsi-history-search [data-session-id='+JSON.stringify(session)+']')
    : page.getByRole('treeitem').filter({hasText:seed});
  await result.click();
  await page.getByText(savedAnswer,{exact:true}).last().waitFor();
  await mark('searched');
  phase = 'stream';
  await submit(prompt);
  await page.getByText('Waiting for fixture release.',{exact:true}).last().waitFor();
  assert(await stop().isVisible(), 'preview must start during a running reply');
  await mark('streamed');
  phase = 'preview';
  if (native) {
    await chooseConversationAction(page, '[data-dock-tab="files"]');
    await page.getByRole('button',{name:file,exact:true}).click();
    const preview = page.locator('.rsi-file-preview').frameLocator('iframe').locator('pre');
    await preview.waitFor();
    assert.equal(await preview.textContent(),contents);
  } else {
    await page.getByRole('button',{name:'Open right sidebar',exact:true}).click();
    await page.getByText('Workspace files',{exact:true}).click();
    await page.getByText(file,{exact:true}).first().click();
    await page.getByText(contents.trim(),{exact:true}).last().waitFor();
  }
  await mark('previewed');
  if (measuringMemory) {
    phase = 'sample active process family';
    const browserRoot = await browserPid(browser);
    let hosts;
    if (native) {
      const pid = /\bpid=(\d+)/.exec(service.run(['host','status']).stdout)?.[1];
      assert(pid, 'resident Host PID missing before sampling');
      hosts = [...new Set([...service.foregroundPids, Number(pid)])];
    } else {
      assert(shell.child.exitCode === null && shell.child.signalCode === null, 'reference Host exited');
      hosts = [shell.child.pid];
    }
    const heap = await pageHeapBytes(page);
    const sampler = fileURLToPath(new URL('../process_memory.py',import.meta.url));
    const {stdout} = await promisify(execFile)(process.env.RSI_MEMORY_PYTHON,
      [sampler,String(browserRoot),'--hosts',...hosts.map(String)], {windowsHide:true});
    assert(await stop().isVisible(), 'reply must still be streaming after memory sampling');
    memory = {memory_samples:JSON.parse(stdout), page_heap_bytes:heap};
  }
  phase = 'settle';
  provider.release(prompt);
  await page.getByText(/Fixture released the model stream\./).last().waitFor();
  await stop().waitFor({state:'hidden'});
  await mark('settled');
  let durable;
  if (!operations && !measuringMemory) {
    phase = 'durable acknowledgement';
    durable = await acknowledgeDurableTurn();
    await mark('durable');
  }
  if (process.argv.includes('--screenshots')) await page.screenshot({path:join(report,'preview.png')});
  if (durable) {
    phase = 'reopen durable turn';
    await openBrowser(await restartProduct());
    await page.locator('['+attribute+'='+JSON.stringify(session)+']').click();
    await page.getByText(prompt,{exact:true}).last().waitFor();
    await page.getByText(/Waiting for fixture release\.[\s\S]*Fixture released the model stream\./).last().waitFor();
    await stop().waitFor({state:'hidden'});
    durable.reopened = true;
  }
  if (durable && native) {
    // Both products launch Chromium and create this blank page before navigation.
    await browser.close();
    const launch = performance.now();
    browser = await chromium.launch(launchBrowserOptions());
    page = await browser.newPage(workbenchPageOptions);
    times.driver = performance.now() - launch;
  }
  const requests = provider.requests.slice(seedRequests).map(promptOf);
  assert.deepEqual(requests, [prompt], 'only the submitted turn should request a model during the measured workflow');
  await writeFile(join(report,'result.json'),JSON.stringify({
    product,browser:browser.version(),...(memory ?? (operations ? {operations} : {times,durable})),seedRequests,requests:requests.length,
  },null,2));
} catch (error) {
  if (page && !page.isClosed()) await page.screenshot({path:join(report,'failure.png'),timeout:5000}).catch(()=>{});
  throw Error(product+' workflow failed during '+phase,{cause:error});
} finally {
  try { await browser?.close(); }
  finally {
    if (native) await service?.close();
    else try { await shell?.close(); } finally { await provider?.close(); }
  }
}
