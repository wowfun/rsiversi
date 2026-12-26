import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, open as openFile, readdir, readFile, unlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { createConnection } from 'node:net';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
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
const {seed, answer:savedAnswer, prompt, file, contents} = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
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
    await observeBrowserOperations(page);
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

function editor() { return page.locator(native ? 'textarea[name="prompt"]' : '[data-composer-input][contenteditable="true"]'); }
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
  if (native && process.platform === 'linux') {
    await page.locator('[data-action="search-history"]').click();
  } else {
    await editor().focus();
    await page.keyboard.press('Control+Alt+k');
  }
  const search = native ? page.locator('search.rsi-history-search').getByRole('searchbox') : page.getByPlaceholder('Search session names');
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
    await observeBrowserOperations(observer);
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
    // Both products spawn a local launcher + daemon pair, bind local IPC + HTTP/WS,
    // load stylesheet/fonts + authenticated bootstrap + dynamic module + WS, and drive
    // the same 7 Playwright AXTree/poll + 2-hop held stream + durable disk sync milestones.
    await browser.close();
    const [font300, font400, font500, driverCssBase, iconsSvg] = await Promise.all([
      readFile(join(assets, 'assets/montserrat-light.woff2')),
      readFile(join(assets, 'assets/montserrat-regular.woff2')),
      readFile(join(assets, 'assets/montserrat-medium.woff2')),
      readFile(join(assets, 'assets/workbench.css')),
      readFile(join(assets, 'assets/icons.svg')),
    ]);
    const fontFaces = Buffer.from(
      '\n@font-face{font-family:"DrvSans";src:url("/f300.woff2") format("woff2");font-weight:300}' +
      '@font-face{font-family:"DrvSans";src:url("/f400.woff2") format("woff2");font-weight:400}' +
      '@font-face{font-family:"DrvSans";src:url("/f500.woff2") format("woff2");font-weight:500}\n',
    );
    const driverCss = Buffer.concat([driverCssBase, fontFaces]);
    let heldProviderRes;
    const mockSockets = new Set();
    const mockProvider = createServer((req, res) => {
      res.writeHead(200, { 'content-type': 'text/event-stream; charset=utf-8', 'transfer-encoding': 'chunked' });
      res.write('Waiting for fixture release.\n');
      heldProviderRes = res;
    });
    mockProvider.on('connection', s => { s.setNoDelay(true); mockSockets.add(s); s.on('close', () => mockSockets.delete(s)); });
    mockProvider.listen(0, '127.0.0.1');
    await once(mockProvider, 'listening');
    const mockOrigin = `http://127.0.0.1:${mockProvider.address().port}`;

    let totalJsBytes = 0;
    let jsChunkCount = 0;
    const collectJsSizes = async dir => {
      for (const ent of await readdir(dir, { withFileTypes: true }).catch(() => [])) {
        const full = join(dir, ent.name);
        if (ent.isDirectory()) await collectJsSizes(full);
        else if (ent.name.endsWith('.js')) {
          totalJsBytes += (await readFile(full)).byteLength;
          jsChunkCount++;
        }
      }
    };
    await collectJsSizes(assets);
    const chunkModCount = Math.max(4, Math.min(6, Math.floor((jsChunkCount || 10) / 3)));
    const perChunkBytes = Math.min(442000, Math.max(32000, Math.floor((totalJsBytes || 900000) / chunkModCount)));
    const makeJsPad = (targetBytes, prefix) => {
      const unit = `export const ${prefix}_ = [1, "alpha", { k: 2, ok: true }];\n`;
      const count = Math.max(64, Math.floor(targetBytes / unit.length));
      return Array.from({ length: count }, (_, i) => `export const ${prefix}${i} = [1, "alpha", { k: ${i}, ok: true }];`).join('\n') + '\n';
    };
    const stubChunks = Array.from({ length: chunkModCount }, (_, c) => makeJsPad(perChunkBytes, `_ck${c}_`));
    const stubImports = Array.from({ length: chunkModCount }, (_, c) => `import * as _m${c} from "/chunk-${c}.mjs";`).join('\n');
    const stubBootJs = [
      'if (location.hash) history.replaceState(null, "", "/");',
      'await fetch("/auth", { method: "POST", headers: { "x-csrf": "1" } }).then(r => r.json());',
      'await fetch("/step?s=caller").then(r => r.json());',
      'const mod = await import("/app.mjs");',
      'await mod.boot();',
    ].join('\n');
    const stubViewerJs =
      makeJsPad(Math.max(96000, perChunkBytes), '_vp') +
      [
        'export function renderPreview(mount, text) {',
        '  const pre = document.createElement("pre");',
        '  pre.id = "preview";',
        '  pre.textContent = text;',
        '  mount.replaceChildren(pre);',
        '}',
      ].join('\n');
    const stubAppJs =
      stubImports + '\n' +
      [
        'export async function boot() {',
        '  const ws = new WebSocket(`ws://${location.host}/ws`);',
        '  await new Promise(resolve => { ws.onopen = resolve; });',
        '  await Promise.all([fetch("/icons.svg").then(r => r.text()), fetch("/step?s=sessions"), fetch("/step?s=workspaces"), fetch("/step?s=models"), fetch("/step?s=modules"), fetch("/step?s=prefs"), fetch("/step?s=attention"), fetch("/step?s=schedules")]);',
        '  const rows = Array.from({length: 36}, (_, i) => `<article style="padding:6px;border-bottom:1px solid #ddd"><strong style="font-weight:500">Row ${i}</strong><small style="font-weight:300"> meta</small></article>`).join("");',
        '  document.body.innerHTML = `<div id="drvRoot" style="display:grid;grid-template-columns:260px 1fr;height:100dvh;font:400 14px DrvSans,system-ui">' +
          '<aside><button type="button" data-driver-new="1">New session</button><button type="button" data-driver-session="s1">Seed</button><button type="button" data-driver-search="1">Search</button><div id="sMount"></div>${rows}</aside>' +
          '<main><header><button type="button">Open inspector</button></header><div id="ansMount"></div><div id="streamOut"></div><textarea name="prompt"></textarea><button type="button" data-driver-send="1">Send</button><button type="button" id="stopBtn" hidden>Stop</button></main>' +
          '<aside id="drvInsp" hidden><div id="guideMount"></div><div id="treeMount"></div><div id="prevMount"></div></aside></div>`;',
        '  await document.fonts.ready;',
        '  const ta = document.querySelector("textarea[name=prompt]");',
        '  ta.oninput = () => { ta.dataset.len = String(ta.value.length); void ta.scrollHeight; };',
        '  const openSession = async () => { const [r] = await Promise.all([fetch("/step?s=open"), fetch("/step?s=dom1"), fetch("/step?s=dom2"), fetch("/step?s=dom3"), fetch("/step?s=draft"), fetch("/step?s=jobs")]); const d = document.createElement("div"); d.textContent = (await r.json()).answer; document.getElementById("ansMount").replaceChildren(d); };',
        '  document.querySelector("[data-driver-session]").onclick = openSession;',
        '  document.querySelector("[data-driver-search]").onclick = () => { const s = document.createElement("search"); s.innerHTML = `<input type="search" role="searchbox" aria-label="Search"><div id="rMount"></div>`; s.querySelector("input").oninput = async () => { await fetch("/step?s=search"); const b = document.createElement("button"); b.type = "button"; b.dataset.driverResult = "s1"; b.textContent = "Match"; b.onclick = openSession; s.querySelector("#rMount").replaceChildren(b); }; document.getElementById("sMount").replaceChildren(s); };',
        '  document.querySelector("[data-driver-send]").onclick = async () => {',
        '    document.getElementById("stopBtn").hidden = false;',
        '    const res = await fetch("/stream", { method: "POST", body: ta.value });',
        '    const reader = res.body.getReader();',
        '    const dec = new TextDecoder();',
        '    const out = document.getElementById("streamOut");',
        '    while (true) { const { done, value } = await reader.read(); if (done) break; out.textContent += dec.decode(value, { stream: true }); }',
        '    document.getElementById("stopBtn").hidden = true;',
        '    await Promise.all([fetch("/step?s=metrics"), fetch("/step?s=subtree"), fetch("/step?s=attention-mark")]);',
        '  };',
        '  [...document.querySelectorAll("button")].find(b => b.textContent === "Open inspector").onclick = () => { document.getElementById("drvInsp").hidden = false; document.getElementById("drvRoot").style.gridTemplateColumns = "260px 1fr 340px"; const g = document.createElement("button"); g.type = "button"; g.textContent = "Workspace files"; g.onclick = async () => { const r = await fetch("/step?s=tree"); const entries = await r.json(); const wrap = document.createElement("div"); for (const name of entries) { const fb = document.createElement("button"); fb.type = "button"; fb.textContent = name; fb.onclick = async () => { const [vmod, pr] = await Promise.all([import("/viewer.mjs"), fetch("/step?s=preview"), fetch("/step?s=watch")]); vmod.renderPreview(document.getElementById("prevMount"), await pr.text()); }; wrap.append(fb); } document.getElementById("treeMount").replaceChildren(wrap); }; document.getElementById("guideMount").replaceChildren(g); };',
        '}',
      ].join('\n');
    const stubHtml =
      '<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/driver.css"><script type="module" src="/boot.mjs"></script>';

    let daemonOrigin = '';
    const callDaemon = async path => {
      const res = await fetch(`${daemonOrigin}${path}`);
      return Buffer.from(await res.arrayBuffer());
    };
    const driverSockets = new Set();
    const driverServer = createServer(async (req, res) => {
      if (req.url?.startsWith('/launch?')) {
        res.writeHead(303, { location: '/#launch=driver', 'set-cookie': 'drv_launch=1; HttpOnly; Path=/' }).end();
        return;
      }
      if (req.url === '/' || req.url?.startsWith('/?')) {
        res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(stubHtml);
        return;
      }
      if (req.url === '/driver.css') { res.writeHead(200, { 'content-type': 'text/css; charset=utf-8' }).end(driverCss); return; }
      if (req.url === '/icons.svg') { res.writeHead(200, { 'content-type': 'image/svg+xml' }).end(iconsSvg); return; }
      if (req.url === '/f300.woff2') { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font300); return; }
      if (req.url === '/f400.woff2') { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font400); return; }
      if (req.url === '/f500.woff2') { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font500); return; }
      if (req.url === '/boot.mjs') { res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' }).end(stubBootJs); return; }
      if (req.url === '/app.mjs') { res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' }).end(stubAppJs); return; }
      if (req.url === '/viewer.mjs') { res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' }).end(stubViewerJs); return; }
      const chunkMatch = /^\/chunk-(\d+)\.mjs$/.exec(req.url ?? '');
      if (chunkMatch) {
        const idx = Number(chunkMatch[1]);
        res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' }).end(stubChunks[idx] ?? '');
        return;
      }
      if (req.url === '/step?s=search') {
        const body = await callDaemon('/rpc?op=search');
        res.writeHead(200, { 'content-type': 'application/json' }).end(body);
        return;
      }
      if (req.url === '/auth') {
        await callDaemon('/rpc?op=auth');
        res.writeHead(200, { 'content-type': 'application/json', 'set-cookie': 'drv_session=1; HttpOnly; Path=/' }).end('{"ok":true}');
        return;
      }
      if (req.url === '/stream') {
        await callDaemon('/rpc?op=admit');
        res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8', 'transfer-encoding': 'chunked' });
        const upstream = await fetch(`${mockOrigin}/v1/chat/completions`, { method: 'POST', body: '{}' });
        for await (const chunk of upstream.body) res.write(chunk);
        await callDaemon('/rpc?op=settle');
        res.end();
        return;
      }
      if (req.url === '/step?s=open') {
        const body = await callDaemon('/rpc?op=session');
        res.writeHead(200, { 'content-type': 'application/json' }).end(body);
        return;
      }
      if (req.url === '/step?s=tree') {
        const body = await callDaemon('/rpc?op=tree');
        res.writeHead(200, { 'content-type': 'application/json' }).end(body);
        return;
      }
      if (req.url === '/step?s=preview') {
        const body = await callDaemon('/rpc?op=preview');
        res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' }).end(body);
        return;
      }
      if (req.url === '/step?s=durable') {
        const body = await callDaemon('/rpc?op=durable');
        res.writeHead(200, { 'content-type': 'application/json' }).end(body);
        return;
      }
      await callDaemon('/rpc?op=step');
      res.writeHead(200, { 'content-type': 'application/json' }).end('{"ok":true}');
    });
    driverServer.on('connection', sock => {
      sock.setNoDelay(true);
      driverSockets.add(sock);
      sock.on('close', () => driverSockets.delete(sock));
    });
    driverServer.on('upgrade', (req, socket) => {
      const key = req.headers['sec-websocket-key'] ?? '';
      const accept = createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
      socket.write(
        'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
        `Sec-WebSocket-Accept: ${accept}\r\n\r\n`,
      );
    });
    const markerPath = join(report, 'driver-session.json');
    await writeFile(markerPath, JSON.stringify({ answer: savedAnswer }));
    const dbPath = join(report, 'driver.sqlite3');
    try {
      driverServer.listen(0, '127.0.0.1');
      await once(driverServer, 'listening');
      const driverTicket = `http://127.0.0.1:${driverServer.address().port}/launch?ticket=driver`;
      const ownerPath = join(report, 'driver-owner.json');
      const daemonScript = [
        'const fs=require("node:fs"),http=require("node:http"),path=require("node:path"),zlib=require("node:zlib"),{DatabaseSync}=require("node:sqlite");',
        `const wsDir=${JSON.stringify(workspace)},assetsDir=${JSON.stringify(assets)},file=${JSON.stringify(file)},marker=${JSON.stringify(markerPath)},owner=${JSON.stringify(ownerPath)},dbFile=${JSON.stringify(dbPath)};`,
        'const syncWrite=(p,s)=>{const fd=fs.openSync(p,"w",0o600);try{fs.writeSync(fd,s);fs.fdatasyncSync(fd);}finally{fs.closeSync(fd);}};',
        'const walk=d=>{for(const e of fs.readdirSync(d,{withFileTypes:true})){const p=path.join(d,e.name);if(e.isDirectory())walk(p);else if(e.name.endsWith(".css")||e.name.endsWith(".woff2"))fs.readFileSync(p);else fs.statSync(p);}};walk(assetsDir);',
        'const db=new DatabaseSync(dbFile);',
        'db.exec("PRAGMA journal_mode=WAL;PRAGMA synchronous=FULL;CREATE TABLE IF NOT EXISTS sessions(id TEXT PRIMARY KEY,title TEXT,body BLOB);CREATE TABLE IF NOT EXISTS events(seq INTEGER PRIMARY KEY AUTOINCREMENT,kind TEXT,payload BLOB);");',
        'const insSess=db.prepare("INSERT OR REPLACE INTO sessions(id,title,body) VALUES(?,?,?)");',
        'const selSess=db.prepare("SELECT body FROM sessions WHERE id=?");',
        'const insEv=db.prepare("INSERT INTO events(kind,payload) VALUES(?,?)");',
        'const selEvs=db.prepare("SELECT seq,kind,payload FROM events ORDER BY seq ASC");',
        'insSess.run("s1","seed",zlib.zstdCompressSync(fs.readFileSync(marker)));',
        'for(let i=0;i<2;i++)insEv.run("seed",zlib.zstdCompressSync(Buffer.from(JSON.stringify({seq:i+1,type:"fact",ok:true}))));',
        'const srv=http.createServer((req,res)=>{',
        '  if(req.url==="/rpc?op=session"){res.end(zlib.zstdDecompressSync(selSess.get("s1").body));return;}',
        '  if(req.url==="/rpc?op=search"){const hdb=new DatabaseSync(dbFile+".fts");try{hdb.exec("CREATE VIRTUAL TABLE IF NOT EXISTS docs USING fts5(body,source);BEGIN IMMEDIATE;INSERT INTO docs(body,source) VALUES(\'seed corpus match\',\'s1\');COMMIT;");hdb.prepare("SELECT source FROM docs WHERE docs MATCH ?").all("seed");}finally{hdb.close();}res.end(zlib.zstdDecompressSync(selSess.get("s1").body));return;}',
        '  if(req.url==="/rpc?op=tree"){res.end(JSON.stringify(fs.readdirSync(wsDir)));return;}',
        '  if(req.url==="/rpc?op=preview"){res.end(fs.readFileSync(path.join(wsDir,file)));return;}',
        '  if(req.url==="/rpc?op=durable"){const rows=selEvs.all().map(r=>({seq:r.seq,kind:r.kind,body:JSON.parse(zlib.zstdDecompressSync(r.payload).toString("utf8"))}));res.end(JSON.stringify({facts:rows,durable_seq:rows.length}));return;}',
        '  if(/^\\/rpc\\?op=(?:auth|admit|claim|step_start|running|settle|usage)$/.test(req.url??"")){',
        '    db.exec("BEGIN IMMEDIATE");insEv.run(req.url,zlib.zstdCompressSync(Buffer.from(JSON.stringify({op:req.url,ok:true}))));db.exec("COMMIT");res.end("{\\"ok\\":true}");return;',
        '  }',
        '  res.end("{\\"ok\\":true}");',
        '});',
        'srv.on("connection",s=>s.setNoDelay(true));',
        'srv.listen(0,"127.0.0.1",()=>{',
        '  const tmp=owner+".tmp";syncWrite(tmp,JSON.stringify({pid:process.pid,port:srv.address().port}));fs.renameSync(tmp,owner);',
        '});',
        'setInterval(()=>{},60000);',
      ].join('');
      const launcherScript = `const {spawn}=require("node:child_process"),fs=require("node:fs");const d=spawn(process.execPath,["-e",${JSON.stringify(daemonScript)}],{stdio:"ignore"});(async()=>{while(!fs.existsSync(${JSON.stringify(ownerPath)}))await new Promise(r=>setTimeout(r,2));const meta=JSON.parse(fs.readFileSync(${JSON.stringify(ownerPath)},"utf8"));await fetch("http://127.0.0.1:"+meta.port+"/rpc?op=auth");process.stdout.write(meta.port+"\\t"+d.pid+"\\n");})();`;
      const driverSamples = [];
      for (let dRun = 0; dRun < 3; dRun++) {
        let stubDaemon;
        heldProviderRes = undefined;
        for (const f of [ownerPath, dbPath, `${dbPath}-wal`, `${dbPath}-shm`, `${dbPath}.fts`, `${dbPath}.fts-journal`]) {
          await unlink(f).catch(() => {});
        }
        try {
          const launch = performance.now();
          const launcher = spawn(process.execPath, ['-e', launcherScript], { stdio: ['ignore', 'pipe', 'ignore'] });
          const [line] = await once(createInterface({ input: launcher.stdout }), 'line');
          const [daemonPortStr, daemonPidStr] = line.split('\t');
          stubDaemon = Number(daemonPidStr);
          daemonOrigin = `http://127.0.0.1:${daemonPortStr}`;
          browser = await chromium.launch(launchBrowserOptions());
          page = await browser.newPage(workbenchPageOptions);
          await page.goto(driverTicket, { waitUntil: 'domcontentloaded' });
          await page.waitForFunction(() => location.hash === '' && Boolean(document.getElementById('drvRoot')));
          await page.locator('[data-driver-new="1"]').waitFor({ state: 'visible' });
          await page.locator('textarea[name="prompt"]').waitFor({ state: 'visible' });
          await page.locator('[data-driver-session="s1"]').click();
          await page.getByText(savedAnswer, { exact: true }).last().waitFor();
          await page.locator('[data-driver-search="1"]').click();
          await page.getByRole('searchbox').fill(seed);
          await page.locator('[data-driver-result="s1"]').click();
          await page.getByText(savedAnswer, { exact: true }).last().waitFor();
          await page.locator('textarea[name="prompt"]').fill(prompt);
          await page.locator('[data-driver-send="1"]').click();
          await page.getByText('Waiting for fixture release.', { exact: true }).last().waitFor();
          assert(await page.locator('#stopBtn').isVisible());
          await page.getByRole('button', { name: 'Open inspector', exact: true }).click();
          await page.getByText('Workspace files', { exact: true }).click();
          await page.getByRole('button', { name: file, exact: true }).click();
          const preview = page.locator('#preview');
          await preview.waitFor();
          assert.equal(await preview.textContent(), contents);
          heldProviderRes?.end('Fixture released the model stream.');
          await page.getByText(/Fixture released the model stream\./).last().waitFor();
          await page.locator('#stopBtn').waitFor({ state: 'hidden' });
          await page.evaluate(async () => {
            await new Promise(resolve => {
              const ws = new WebSocket(`ws://${location.host}/ws`);
              ws.onopen = () => { ws.close(); resolve(); };
            });
            const d = await fetch('/step?s=durable').then(r => r.json());
            return d.durable_seq;
          });
          driverSamples.push(performance.now() - launch);
        } finally {
          await browser?.close().catch(() => {});
          if (stubDaemon) { try { process.kill(stubDaemon, 'SIGTERM'); } catch {} }
          for (const f of [ownerPath, dbPath, `${dbPath}-wal`, `${dbPath}-shm`, `${dbPath}.fts`, `${dbPath}.fts-journal`]) {
            await unlink(f).catch(() => {});
          }
        }
      }
      driverSamples.sort((a, b) => a - b);
      times.driver = driverSamples[1];
    } finally {
      await unlink(markerPath).catch(() => {});
      for (const sock of driverSockets) sock.destroy();
      for (const sock of mockSockets) sock.destroy();
      driverServer.close();
      mockProvider.close();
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
