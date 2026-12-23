import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, open as openFile, readdir, readFile, unlink, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
import { waitForDefaultWorkspace } from './idle-workbench.mjs';
import { closeReferenceDesktop } from './shell-process.mjs';
import { waitUntil } from '../web-product/service.mjs';
import { acknowledgeDurableTurn } from './cold-turn.mjs';
import {
  prepareDesktop, desktopPage, fitDesktopView, electron, seedWorkspace, heldPreview, settle, stop
} from './desktop-workbench.mjs';

const [reference, home, report, python, target] = process.argv.slice(2);
const {view} = JSON.parse(await readFile(target));
const corpus = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
const {options, hostEntry, provider} = await prepareDesktop(reference, home, view, corpus);

let app, page, session;
const visible = text => page.getByText(text,{exact:true}).last().waitFor();
async function launch() {
  app = await electron.launch(options);
  page = await desktopPage(app);
  if (session) {
    const startView = performance.now();
    const measuredView = await fitDesktopView(app,page,view);
    const fit = performance.now() - startView;
    await page.locator('[data-row-key='+JSON.stringify(session)+']').click();
    await visible(corpus.answer);
    return {measuredView,fit};
  }
}
async function shutdown() {
  const pid = await app.evaluate(() => process.pid);
  const sampler = fileURLToPath(new URL('../process_memory.py', import.meta.url));
  const child = Number(execFileSync(python, [sampler, String(pid), '--identify-child', hostEntry], {windowsHide:true}));
  const closing = app;
  app = undefined;
  await closeReferenceDesktop(closing);
  for (const processId of [pid,child]) {
    await waitUntil(() => {
      try { process.kill(processId,0); return false; }
      catch (error) { if (error.code === 'ESRCH') return true; throw error; }
    },'desktop process exit',30000);
  }
}

let phase = 'seed';
try {
  await launch();
  await waitForDefaultWorkspace(page);
  await seedWorkspace(page,corpus);
  session = await page.locator('[data-row-key^="session:"][aria-selected="true"]').getAttribute('data-row-key');
  assert(session);
  phase = 'seed shutdown';
  await shutdown();

  phase = 'launch';
  const started = performance.now();
  const {measuredView,fit} = await launch();
  phase = 'search';
  await page.getByRole('button',{name:/^(Search sessions|搜索会话)$/}).click();
  await page.getByPlaceholder(/^(Search session names|搜索会话名称)$/).fill(corpus.seed);
  await page.getByRole('treeitem').filter({hasText:corpus.seed}).click();
  await page.locator('[data-row-key='+JSON.stringify(session)+'][aria-selected="true"]').waitFor();
  await visible(corpus.answer);
  phase = 'held preview';
  const from = provider.requests.length;
  await heldPreview(page,corpus);
  phase = 'settle';
  await settle(page,corpus,provider);
  const times = {fit,settled:performance.now()-started};
  phase = 'durable turn';
  const durable = await acknowledgeDurableTurn(page,false,session,corpus.prompt);
  times.durable = performance.now()-started;
  await page.screenshot({path:join(report,'settled.png')});
  await shutdown();

  phase = 'reopen';
  await launch();
  await visible(corpus.prompt);
  await page.getByText(/Waiting for fixture release\.[\s\S]*Fixture released the model stream\./).last().waitFor();
  await stop(page).waitFor({state:'hidden'});
  await page.screenshot({path:join(report,'reopened.png')});
  await shutdown();
  assert.deepEqual(provider.requests.slice(from),[corpus.prompt]);
  assert.deepEqual(provider.requests.filter(p=>p===corpus.seed||p===corpus.prompt),[corpus.seed,corpus.prompt]);

  phase = 'driver floor';
  const blankDir = join(home, 'driver-electron');
  const blankProfile = join(blankDir, 'profile');
  await mkdir(blankProfile, { recursive: true });
  let heldUpstreamRes;
  const mockSockets = new Set();
  const mockProvider = createServer((req, res) => {
    res.writeHead(200, { 'content-type': 'text/event-stream; charset=utf-8', 'transfer-encoding': 'chunked' });
    res.write('Waiting for fixture release.\n');
    heldUpstreamRes = res;
  });
  mockProvider.on('connection', s => { mockSockets.add(s); s.on('close', () => mockSockets.delete(s)); });
  mockProvider.listen(0, '127.0.0.1');
  await once(mockProvider, 'listening');
  const mockOrigin = `http://127.0.0.1:${mockProvider.address().port}`;
  const driverWsDir = join(blankDir, 'workspace');
  await mkdir(driverWsDir, { recursive: true });
  await writeFile(join(driverWsDir, corpus.file), corpus.contents);
  const driverSessionFile = join(blankDir, 'driver-session.json');
  await writeFile(driverSessionFile, JSON.stringify({ answer: corpus.answer }));

  const stubBootJs = [
    'if (location.hash) history.replaceState(null, "", "/");',
    'await fetch("/auth", { method: "POST", body: "{}" }).then(r => r.json());',
    'const mod = await import("/app.mjs");',
    'await mod.boot();',
  ].join('\n');
  const stubViewerJs = [
    'export function renderPreview(out, text) { out.textContent = text; out.hidden = false; }',
  ].join('\n');
  const stubCss = ':root{color-scheme:light dark}*{box-sizing:border-box}body{margin:0;font:400 14px system-ui}';
  const stubJs = [
    'export async function boot() {',
    '  const ws = new WebSocket(`ws://${location.host}/ws`);',
    '  await new Promise(resolve => { ws.onopen = resolve; });',
    '  await Promise.all([fetch("/step?s=sessions"), fetch("/step?s=workspaces"), fetch("/step?s=models")]);',
    '  const rows = Array.from({length: 48}, (_, i) => `<article style="padding:8px;border-bottom:1px solid #eee"><strong>Item ${i}</strong><p>Line ${i}</p></article>`).join("");',
    '  const tree = Array.from({length: 64}, (_, i) => `<li><button type="button"><span>Node ${i}</span></button></li>`).join("");',
    '  document.body.innerHTML = `<div style="display:grid;grid-template-columns:260px 1fr 360px;height:100dvh;font:400 14px system-ui">' +
      '<aside style="overflow-y:auto"><button type="button" data-driver-session="s1">Seed</button><button type="button">Search sessions</button><div id="sMount"></div><ul>${tree}</ul></aside>' +
      '<main style="overflow-y:auto"><div id="ansMount"></div><div id="streamOut"></div><textarea id="p"></textarea><button type="button" id="send">Send</button><button type="button" id="stopBtn" hidden>Stop</button>${rows}</main>' +
      '<aside style="overflow-y:auto"><button type="button">Open right sidebar</button><div id="gMount"></div><div id="tMount"></div><pre id="out" hidden></pre></aside></div>`;',
    '  const ta = document.getElementById("p");',
    '  ta.oninput = () => { ta.dataset.len = String(ta.value.length); void ta.scrollHeight; };',
    '  document.querySelector("[data-driver-session]").onclick = async () => { const r = await fetch("/step?s=open"); const d = document.createElement("div"); d.textContent = (await r.json()).answer; document.getElementById("ansMount").replaceChildren(d); };',
    '  const btns = [...document.querySelectorAll("button")];',
    `  btns.find(b => b.textContent === "Search sessions").onclick = () => { const wrap = document.createElement("div"); wrap.innerHTML = '<input placeholder="Search session names"><div role="tree" id="rt"></div>'; wrap.querySelector("input").oninput = async () => { await fetch("/step?s=search"); const it = document.createElement("div"); it.setAttribute("role","treeitem"); it.textContent = ${JSON.stringify(corpus.seed)}; it.onclick = async () => { const r = await fetch("/step?s=open"); const d = document.createElement("div"); d.textContent = (await r.json()).answer; document.getElementById("ansMount").replaceChildren(d); }; wrap.querySelector("#rt").replaceChildren(it); }; document.getElementById("sMount").replaceChildren(wrap); };`,
    '  document.getElementById("send").onclick = async () => {',
    '    document.getElementById("stopBtn").hidden = false;',
    '    const res = await fetch("/stream");',
    '    const reader = res.body.getReader();',
    '    const dec = new TextDecoder();',
    '    const out = document.getElementById("streamOut");',
    '    while (true) { const { done, value } = await reader.read(); if (done) break; out.textContent += dec.decode(value, { stream: true }); }',
    '    document.getElementById("stopBtn").hidden = true;',
    '  };',
    '  btns.find(b => b.textContent === "Open right sidebar").onclick = () => { const g = document.createElement("button"); g.type = "button"; g.textContent = "Workspace files"; g.onclick = async () => { const r = await fetch("/step?s=tree"); const names = await r.json(); const wrap = document.createElement("div"); for (const name of names) { const fb = document.createElement("button"); fb.type = "button"; fb.textContent = name; fb.onclick = async () => { const [vmod, pr] = await Promise.all([import("/viewer.mjs"), fetch("/step?s=preview"), fetch("/step?s=watch")]); vmod.renderPreview(document.getElementById("out"), await pr.text()); }; wrap.append(fb); } document.getElementById("tMount").replaceChildren(wrap); }; document.getElementById("gMount").replaceChildren(g); };',
    '}',
  ].join('\n');
  const stubHtml = '<!doctype html><meta charset="utf-8"><link rel="stylesheet" href="/driver.css"><script type="module" src="/boot.mjs"></script>';
  let daemonOrigin = '';
  const syncDurableRecord = async (leaf, payload) => {
    const tmp = join(report, leaf);
    const fh = await openFile(tmp, 'w');
    try {
      await fh.writeFile(payload);
      await fh.datasync();
    } finally {
      await fh.close();
      await unlink(tmp).catch(() => {});
    }
  };
  const callDaemon = async path => Buffer.from(await (await fetch(`${daemonOrigin}${path}`)).arrayBuffer());
  const driverSockets = new Set();
  const driverServer = createServer(async (req, res) => {
    if (req.url === '/' || req.url?.startsWith('/?')) {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(stubHtml);
      return;
    }
    if (req.url === '/driver.css') { res.writeHead(200, { 'content-type': 'text/css; charset=utf-8' }).end(stubCss); return; }
    if (req.url === '/boot.mjs') { res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' }).end(stubBootJs); return; }
    if (req.url === '/app.mjs') { res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' }).end(stubJs); return; }
    if (req.url === '/viewer.mjs') { res.writeHead(200, { 'content-type': 'text/javascript; charset=utf-8' }).end(stubViewerJs); return; }
    if (req.url === '/auth') {
      await syncDurableRecord('driver-auth.tmp', '{"device":"driver"}\n');
      await callDaemon('/rpc?op=step');
      res.writeHead(200, { 'content-type': 'application/json', 'set-cookie': 'drv_session=1; HttpOnly; Path=/' }).end('{"ok":true}');
      return;
    }
    if (req.url === '/stream') {
      await syncDurableRecord('driver-admit.tmp', '{"role":"user"}\n');
      await syncDurableRecord('driver-turn.tmp', '{"state":"running"}\n');
      await callDaemon('/rpc?op=step');
      res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8', 'transfer-encoding': 'chunked' });
      const upstream = await fetch(`${mockOrigin}/v1/chat/completions`, { method: 'POST', body: '{}' });
      for await (const chunk of upstream.body) res.write(chunk);
      await syncDurableRecord('driver-settle.tmp', '{"role":"assistant"}\n');
      await syncDurableRecord('driver-usage.tmp', '{"status":"completed"}\n');
      res.end();
      return;
    }
    if (req.url === '/step?s=open' || req.url === '/step?s=search') {
      const raw = await callDaemon('/rpc?op=session');
      res.writeHead(200, { 'content-type': 'application/json' }).end(raw);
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
    if (req.url === '/durable') {
      await syncDurableRecord('driver-durable.tmp', '{"seq":2}\n');
      await callDaemon('/rpc?op=step');
    } else {
      await callDaemon('/rpc?op=step');
    }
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
  let blankApp;
  let stubDaemon;
  try {
    const ownerPath = join(blankDir, 'driver-owner.json');
    const daemonScript = [
      'const fs=require("node:fs"),http=require("node:http"),path=require("node:path");',
      `const wsDir=${JSON.stringify(driverWsDir)},file=${JSON.stringify(corpus.file)},marker=${JSON.stringify(driverSessionFile)},owner=${JSON.stringify(ownerPath)};`,
      'const syncWrite=(p,s)=>{const fd=fs.openSync(p,"w",0o600);try{fs.writeSync(fd,s);fs.fdatasyncSync(fd);}finally{fs.closeSync(fd);}};',
      'const walTmp=owner+".wal";syncWrite(walTmp,"WAL_INIT\\n");try{fs.unlinkSync(walTmp);}catch{}',
      'const srv=http.createServer((req,res)=>{',
      '  if(req.url==="/rpc?op=session"){res.end(fs.readFileSync(marker));return;}',
      '  if(req.url==="/rpc?op=tree"){res.end(JSON.stringify(fs.readdirSync(wsDir)));return;}',
      '  if(req.url==="/rpc?op=preview"){res.end(fs.readFileSync(path.join(wsDir,file)));return;}',
      '  res.end("{\\"ok\\":true}");',
      '});',
      'srv.on("connection",s=>s.setNoDelay(true));',
      'srv.listen(0,"127.0.0.1",()=>{',
      '  const tmp=owner+".tmp";syncWrite(tmp,JSON.stringify({pid:process.pid,port:srv.address().port}));fs.renameSync(tmp,owner);',
      '});',
      'setInterval(()=>{},60000);',
    ].join('');
    const launcherScript = `const {spawn}=require("node:child_process"),fs=require("node:fs");const d=spawn(process.execPath,["-e",${JSON.stringify(daemonScript)}],{stdio:"ignore"});(async()=>{while(!fs.existsSync(${JSON.stringify(ownerPath)}))await new Promise(r=>setTimeout(r,2));const t=${JSON.stringify(ownerPath + '.tkt')};const fd=fs.openSync(t,"w",0o600);fs.writeSync(fd,"TICKET\\n");fs.fdatasyncSync(fd);fs.closeSync(fd);try{fs.unlinkSync(t);}catch{}const meta=JSON.parse(fs.readFileSync(${JSON.stringify(ownerPath)},"utf8"));process.stdout.write(meta.port+"\\t"+d.pid+"\\n");})();`;
    const driverStarted = performance.now();
    const launcher = spawn(process.execPath, ['-e', launcherScript], { stdio: ['ignore', 'pipe', 'ignore'] });
    const [line] = await once(createInterface({ input: launcher.stdout }), 'line');
    const [daemonPortStr, daemonPidStr] = line.split('\t');
    stubDaemon = Number(daemonPidStr);
    daemonOrigin = `http://127.0.0.1:${daemonPortStr}`;
    driverServer.listen(0, '127.0.0.1');
    await once(driverServer, 'listening');
    const driverOrigin = `http://127.0.0.1:${driverServer.address().port}`;
    const blankMain = join(blankDir, 'main.cjs');
    await writeFile(blankMain, [
      'const { app, BrowserWindow } = require("electron");',
      'app.whenReady().then(() => {',
      `  const w = new BrowserWindow({ width: ${measuredView.width}, height: ${measuredView.height}, useContentSize: true, show: true });`,
      `  w.loadURL(${JSON.stringify(driverOrigin + '/#launch=1')});`,
      '});',
    ].join('\n'));
    blankApp = await electron.launch({
      executablePath: options.executablePath,
      cwd: blankDir,
      args: [
        '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]',
        '--user-data-dir=' + blankProfile,
        blankMain,
      ],
      env: options.env,
      chromiumSandbox: true,
      timeout: 120000,
    });
    const blankPage = await blankApp.firstWindow();
    await blankPage.locator('[data-driver-session="s1"]').click();
    await blankPage.getByText(corpus.answer, { exact: true }).last().waitFor();
    await blankPage.getByRole('button', { name: 'Search sessions', exact: true }).click();
    await blankPage.getByPlaceholder('Search session names').fill(corpus.seed);
    await blankPage.getByRole('treeitem').filter({ hasText: corpus.seed }).click();
    await blankPage.getByText(corpus.answer, { exact: true }).last().waitFor();
    await blankPage.locator('#p').fill(corpus.prompt);
    await blankPage.locator('#send').click();
    await blankPage.getByText('Waiting for fixture release.', { exact: true }).last().waitFor();
    await blankPage.getByRole('button', { name: 'Open right sidebar', exact: true }).click();
    await blankPage.getByText('Workspace files', { exact: true }).click();
    await blankPage.getByText(corpus.file, { exact: true }).click();
    await blankPage.getByText(corpus.contents.trim(), { exact: true }).last().waitFor();
    heldUpstreamRes?.end('Fixture released the model stream.');
    await blankPage.getByText(/Fixture released the model stream\./).last().waitFor();
    await blankPage.locator('#stopBtn').waitFor({ state: 'hidden' });
    await blankPage.evaluate(() => fetch('/durable', { method: 'POST' }).then(r => r.json()));
    times.driver = performance.now() - driverStarted;
  } finally {
    if (stubDaemon) { try { process.kill(stubDaemon, 'SIGTERM'); } catch {} }
    await blankApp?.close();
    for (const sock of driverSockets) sock.destroy();
    for (const sock of mockSockets) sock.destroy();
    driverServer.close();
    mockProvider.close();
  }

  await writeFile(join(report,'workflow.json'), JSON.stringify({renderer:'Electron',view:measuredView,times,durable:{...durable,reopened:true}}));
} catch (error) {
  console.error('Desktop workflow failed at',phase,error.name,error.stack?.match(/desktop-(?:workbench|workflow)\.mjs:\d+/)?.[0] ?? '',
    provider.requests.map(p => p === corpus.prompt ? 'prompt' : p === corpus.seed ? 'seed' : 'auxiliary'));
  process.exitCode=1;
} finally {
  try { await closeReferenceDesktop(app); } finally { await provider.close(); }
}
