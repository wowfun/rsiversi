import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { createConnection } from 'node:net';
import { join } from 'node:path';
import { measureWorkflowFloor, startWorkflowFloor } from './workflow-floor.mjs';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { reviewedToolReply, startService, waitUntil } from '../web-product/service.mjs';
import { acknowledgeDurableTurn } from './cold-turn.mjs';
import { chooseConversationAction, launchBrowserOptions, fixtureDefaultWorkspace, waitForWorkbench } from '../web-product/workbench-browser.mjs';
import { messagesProvider, presentFile } from './messages-provider.mjs';
import { observeBrowserOperations, readBrowserCalls, startCollector } from './browser-operations.mjs';
import { openSettings, waitForTheme } from './workbench-settings.mjs';
import { sendReferenceSeed } from './idle-workbench.mjs';
import { launchShell, configureReferenceWorkspace } from './shell-process.mjs';
import { browserPid, pageHeapBytes, workbenchPageOptions } from './browser-memory.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
const corpus = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
const {seed, answer:savedAnswer, prompt, file, contents} = corpus;
const times = {};
const ceremonyOnly = process.argv.includes('--ceremony');
const collector = ceremonyOnly ? await startCollector(product) : null;
const operations = process.argv.includes('--browser-operations') ? {} : null;
const scriptedTurn = operations ? {seed:'Present the workflow preview file.', tool:presentFile(file)} : undefined;
const measuringMemory = process.argv.includes('--active-web-memory');
let memory;
let service, provider, shell, browser, page, session, workspace, started;
let phase = 'preparation';

async function openBrowser(ticket) {
  browser = await chromium.launch(launchBrowserOptions());
  if (operations && phase !== 'preparation') {
    const context = await browser.newContext(workbenchPageOptions);
    page = await context.newPage();
    await observeBrowserOperations(page, product);
  } else {
    page = await browser.newPage(workbenchPageOptions);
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

function editor() { return page.locator(native ? '[data-composer-input]' : '[data-composer-input][contenteditable="true"]'); }
function stop() {
  return native ? page.locator('[data-action="stop-turn"]') : page.getByRole('button',{name:'Stop generating',exact:true});
}
async function submit(text) {
  const input = editor();
  const send = native ? page.locator('[data-action="send-prompt"]') : page.getByRole('button',{name:'Send message',exact:true});
  if (!native && text === seed) return sendReferenceSeed(input, send, text);
  await input.fill(text);
  await send.click();
}
async function verifyToolTurn() {
  await page.getByText(reviewedToolReply,{exact:true}).waitFor();
  await stop().waitFor({state:'hidden'});
  const cards = page.locator(native ? '.rsi-delivery-card' : '[data-presented-file]');
  await cards.filter({hasText:file}).waitFor();
  assert.equal(await cards.count(), 1);
}
async function mark(stage) {
  if (!operations) {
    times[stage] = performance.now() - started;
  } else if (stage !== 'launch_link') {
    operations[stage] = collector ? await collector.sample(page, service) : await readBrowserCalls(page);
  }
}
const launchReference = () => launchShell({ product, home, reference, collector,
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
    collector?.launched();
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

await mkdir(report,{recursive:true});
try {
  if (native) {
    service = await startService({binary, assets, report, localWeb: true, defaultWorkspace: true, scriptedTurn});
    provider = service.provider;
    workspace = service.workspace;
    await openBrowser(service.launchUrl);
    await fixtureDefaultWorkspace(page, service.home);
  } else {
    workspace = await configureReferenceWorkspace(home);
    provider = await messagesProvider(prompt, scriptedTurn);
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
  const promptOf = request => request.completedTool ? 'tool-result' : request.prompt ?? request;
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
  const searchButton = native ? page.locator('[data-action="search-history"]')
    : page.getByRole('button', {name: 'Search sessions', exact: true});
  await searchButton.click();
  const search = native ? page.locator('search.rsi-history-search').getByRole('searchbox')
    : page.getByPlaceholder('Search sessions', {exact: true});
  await search.fill(seed);
  const result = native ? page.locator('search.rsi-history-search [data-session-id='+JSON.stringify(session)+']')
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
    await page.locator('[data-action="open-inspector"]').click();
    await page.locator('#rsi-inspector .rsi-inspector-start [data-guide="files"]').click();
    await page.getByRole('button',{name:file,exact:true}).click();
    const preview = page.locator('.rsi-file-preview .rsi-inline-preview pre');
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
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    await new Promise(resolve => setTimeout(resolve, 180));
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
  if (!measuringMemory) {
    phase = 'durable acknowledgement';
    durable = await acknowledgeDurableTurn(page,native,session,prompt);
    await mark('durable');
  }
  if (process.argv.includes('--screenshots')) await page.screenshot({path:join(report,'preview.png')});
  if (operations) {
    phase = 'present the workspace preview file';
    await submit(scriptedTurn.seed);
    await verifyToolTurn();
    await mark('tool_settled');
    phase = 'open appearance observer';
    const observer = await page.context().newPage();
    await observeBrowserOperations(observer, product);
    await observer.goto(new URL(page.url()).origin,{waitUntil:'domcontentloaded'});
    await waitForTheme(observer, native, 'light');
    operations.observer_opened = collector ? await collector.sample(page, service, observer) : await readBrowserCalls(observer);
    phase = 'write appearance preference';
    const settings = await openSettings(page, native, 'en');
    await waitForTheme(page, native, 'light');
    if (collector) operations.settings_opened = await collector.sample(page, service, observer);
    else await mark('settings_opened');
    if (native) await settings.locator('label:has(#rsi-theme-dark)').click();
    else await settings.getByRole('button',{name:'Dark',exact:true}).click();
    await Promise.all([page, observer].map(tab => waitForTheme(tab, native, 'dark')));
    if (collector) operations.appearance_selected = await collector.sample(page, service, observer);
    else {
      await mark('appearance_selected');
      operations.observer_changed = await readBrowserCalls(observer);
    }
  }
  if (durable) {
    phase = 'reopen durable turn';
    await openBrowser(await restartProduct());
    await page.locator('['+attribute+'='+JSON.stringify(session)+']').click();
    await page.getByText(prompt,{exact:true}).last().waitFor();
    await page.getByText(/Waiting for fixture release\.[\s\S]*Fixture released the model stream\./).last().waitFor();
    await stop().waitFor({state:'hidden'});
    durable.reopened = true;
    if (operations) {
      await verifyToolTurn();
      await mark('reopened');
      phase = 'verify saved appearance';
      await waitForTheme(page, native, 'dark');
      const settings = await openSettings(page, native, 'en');
      if (native) await settings.locator('#rsi-theme-dark:checked').waitFor({state:'attached'});
      else await settings.getByRole('button',{name:'Dark',exact:true,pressed:true}).waitFor();
      await mark('appearance_restored');
    }
  }
  if (durable && native && !operations) {
    phase = 'driver floor';
    await browser.close();
    const launch = performance.now();
    const floor = await startWorkflowFloor();
    try {
      browser = await chromium.launch(launchBrowserOptions());
      page = await browser.newPage(workbenchPageOptions);
      await page.goto(floor.ticket, {waitUntil:'domcontentloaded'});
      Object.assign(times, await measureWorkflowFloor(page, corpus, floor.release, () => performance.now() - launch));
      if (process.argv.includes('--screenshots')) await page.screenshot({path:join(report, 'driver.png')});
    } finally {
      await floor.close();
    }
  }
  const requests = provider.requests.slice(seedRequests).map(promptOf);
  assert.deepEqual(requests, operations ? [prompt, scriptedTurn.seed, 'tool-result'] : [prompt],
    'the workflow must issue each expected model request exactly once');
  const lifecycle_totals = collector && {
    lifecycle_1: collector.totals([operations.authenticated_workbench]),
    lifecycle_2: collector.totals([operations.opened]),
    lifecycle_5: collector.totals([operations.searched]),
    lifecycle_7: collector.totals([operations.streamed, operations.previewed, operations.settled,
      operations.durable, operations.tool_settled]),
    lifecycle_9: collector.totals([operations.observer_opened, operations.settings_opened,
      operations.appearance_selected, operations.reopened, operations.appearance_restored]),
  };
  await writeFile(join(report,'result.json'),JSON.stringify({
    product,browser:browser.version(),...(collector ? {lifecycle_totals} : memory ?? (operations ? {operations} : {times,durable})),seedRequests,requests:requests.length,
  },null,2));
} catch (error) {
  if (page && !page.isClosed()) await page.screenshot({path:join(report,'failure.png'),timeout:5000}).catch(()=>{});
  throw Error(product+' workflow failed during '+phase,{cause:error});
} finally {
  collector?.close();
  try { await browser?.close(); }
  finally {
    if (native) await service?.close();
    else try { await shell?.close(); } finally { await provider?.close(); }
  }
}
