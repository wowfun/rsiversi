import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { waitForDefaultWorkspace } from './idle-workbench.mjs';
import { closeReferenceDesktop } from './shell-process.mjs';
import {
  prepareDesktop, desktopPage, fitDesktopView, electron, seedWorkspace, heldPreview, settle
} from './desktop-workbench.mjs';

const [reference, home, report, targetFile, python] = process.argv.slice(2);
const {view, workspace, active_workspace:corpus} = JSON.parse(await readFile(targetFile));
const {options, hostEntry, provider} = await prepareDesktop(reference, home, view, corpus);
let app;
try {
  app = await electron.launch(options);
  const page = await desktopPage(app);
  const selectedWorkspace = await waitForDefaultWorkspace(page);
  if (!corpus) assert.equal(selectedWorkspace, workspace);
  const measuredView = await fitDesktopView(app,page,view);
  if (corpus) {
    await seedWorkspace(page,corpus);
    await heldPreview(page,corpus);
  }
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  await new Promise(resolve => setTimeout(resolve, 200));
  const sampler = fileURLToPath(new URL('../process_memory.py', import.meta.url));
  const {pid, version} = await app.evaluate(() => ({pid:process.pid, version:process.versions.electron}));
  const {stdout} = await promisify(execFile)(python, [sampler, String(pid), '--host-child', hostEntry],
    {encoding:'utf8',windowsHide:true});
  const samples = JSON.parse(stdout);
  const mode = corpus ? 'active' : 'idle';
  const window = await app.browserWindow(page);
  try {
    const png = await window.evaluate(async w => {
      const frame = await w.capturePage();
      if (frame.isEmpty()) throw Error('Empty Electron window capture');
      return frame.toPNG().toString('base64');
    });
    await writeFile(join(report,mode+'-desktop.png'), Buffer.from(png,'base64'));
  } finally {
    await window.dispose();
  }
  if (corpus) {
    assert.equal(await page.locator('[data-row-key^="session:"]').count(),1);
    await settle(page,corpus,provider);
    assert.deepEqual(provider.requests.filter(p => p === corpus.seed || p === corpus.prompt),
      [corpus.seed, corpus.prompt]);
  }
  await closeReferenceDesktop(app);
  app = undefined;

  const blankFonts = {
    '/f300.woff2': await readFile(new URL('../../../apps/web/src/theme/montserrat-light.woff2', import.meta.url)),
    '/f400.woff2': await readFile(new URL('../../../apps/web/src/theme/montserrat-regular.woff2', import.meta.url)),
    '/f500.woff2': await readFile(new URL('../../../apps/web/src/theme/montserrat-medium.woff2', import.meta.url)),
  };
  const blankServer = createServer((req, res) => {
    if (req.url && Object.hasOwn(blankFonts, req.url)) {
      res.writeHead(200, {'content-type': 'font/woff2'});
      res.end(blankFonts[req.url]);
      return;
    }
    if (req.url === '/m.js') {
      res.writeHead(200, {'content-type': 'text/javascript; charset=utf-8'});
      res.end([
        'const ws = new WebSocket(`ws://${location.host}/ws`);',
        'await new Promise(resolve => { ws.onopen = resolve; });',
        'ws.send("{}");',
        'const streamRes = await fetch("/ping");',
        'const reader = streamRes.body.getReader();',
        'const dec = new TextDecoder();',
        'while (true) { const {done, value} = await reader.read(); if (done) break; dec.decode(value, {stream: true}); }',
        'new Intl.DateTimeFormat("en", {dateStyle: "medium", timeStyle: "short"}).format(0);',
        'new Intl.NumberFormat("en").format(1000);',
        'new Intl.Collator("en").compare("a", "b");',
        'try { localStorage.getItem("__blank"); } catch {}',
        'history.replaceState(null, "", "/");',
        'matchMedia("(prefers-color-scheme: dark)").matches;',
        'document.body.style.margin = "0";',
        'const rows = Array.from({length: 48}, (_, i) => `<article class="row" style="padding:8px;border-bottom:1px solid #eee"><strong style="font-weight:500">Item ${i}</strong><p style="font-weight:400;margin:4px 0">Line ${i}</p><small style="font-weight:300">Note ${i}</small><button type="button" class="act">Act ${i}</button></article>`).join("");',
        'const tree = Array.from({length: 64}, (_, i) => `<li><button type="button" class="tree-btn"><span>Node ${i}</span></button></li>`).join("");',
        'const codeText = Array.from({length: 120}, (_, i) => `const item_${i} = ${i} + "value";`).join("\\n");',
        'document.body.innerHTML = `<style>',
        ':root{color-scheme:light dark}',
        '@font-face{font-family:"BlankSans";src:url("/f300.woff2") format("woff2");font-weight:300}',
        '@font-face{font-family:"BlankSans";src:url("/f400.woff2") format("woff2");font-weight:400}',
        '@font-face{font-family:"BlankSans";src:url("/f500.woff2") format("woff2");font-weight:500}',
        '.row:has(> .act:focus-visible),.tree-btn:is(:hover,:focus-visible){background:light-dark(#f3f4f6,#2a2d34)}',
        '</style>',
        '<div style="display:grid;grid-template-columns:260px 1fr 360px;height:100dvh;font:400 14px BlankSans,system-ui">',
        '  <aside style="overflow-y:auto;border-right:1px solid #ccc"><search><input type="search" aria-label="s"></search><nav><ul>${tree}</ul></nav></aside>',
        '  <main style="overflow-y:auto;display:flex;flex-direction:column;gap:8px"><textarea aria-label="t"></textarea><button type="button">Blank</button><canvas width="128" height="128"></canvas><svg viewBox="0 0 16 16" width="16" height="16"><path d="M0 0h16v16H0z"/></svg>${rows}</main>',
        '  <aside style="overflow-y:auto;border-left:1px solid #ccc"><details open><summary>d</summary><pre id="c">${codeText}</pre></details><ul>${tree}</ul></aside>',
        '  <div popover="auto" id="p"><button type="button">item</button></div>',
        '  <dialog id="dlg"><button type="button">ok</button></dialog>',
        '</div>`;',
        'await document.fonts.ready;',
        'for (const el of document.querySelectorAll("aside, main")) { el.scrollTop = 120; el.scrollTop = 0; }',
        'const pop = document.getElementById("p"); pop.showPopover?.(); pop.hidePopover?.();',
        'const dlg = document.getElementById("dlg"); dlg.showModal?.(); dlg.close?.();',
        'if (window.CSS?.highlights && typeof Highlight === "function") {',
        '  const tn = document.getElementById("c").firstChild;',
        '  const len = tn.data.length;',
        '  for (let b = 0; b < 6; b++) {',
        '    const h = new Highlight();',
        '    for (let i = b * 8; i + 5 < len; i += 48) h.add(new StaticRange({startContainer: tn, startOffset: i, endContainer: tn, endOffset: i + 5}));',
        '    CSS.highlights.set("tok-" + b, h);',
        '  }',
        '}',
        'const ro = new ResizeObserver(() => {}); ro.observe(document.body); ro.disconnect();',
        'const io = new IntersectionObserver(() => {}); io.observe(document.body); io.disconnect();',
        'const mo = new MutationObserver(() => {}); mo.observe(document.body, {childList: true}); mo.disconnect();',
      ].join('\n'));
      return;
    }
    if (req.url === '/ping') {
      res.writeHead(200, {'content-type': 'application/json'});
      res.end('{}');
      return;
    }
    res.writeHead(200, {'content-type': 'text/html; charset=utf-8'});
    res.end('<!doctype html><meta charset="utf-8"><script type="module" src="/m.js"></script>');
  });
  blankServer.on('upgrade', (req, socket) => {
    const accept = createHash('sha1')
      .update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11')
      .digest('base64');
    socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + '\r\n\r\n');
  });
  await new Promise(resolve => blankServer.listen(0, '127.0.0.1', resolve));
  const blankPort = blankServer.address().port;
  const blankDir = join(home, 'blank-electron');
  const blankProfile = join(blankDir, 'profile');
  await mkdir(blankProfile, { recursive: true });
  const blankMain = join(blankDir, 'main.cjs');
  await writeFile(blankMain, [
    'const { app, BrowserWindow } = require("electron");',
    'app.whenReady().then(() => {',
    `  const w = new BrowserWindow({ width: ${measuredView.width}, height: ${measuredView.height}, useContentSize: true, show: true });`,
    `  w.loadURL("http://127.0.0.1:${blankPort}/");`,
    '});',
  ].join('\n'));
  let blankApp;
  try {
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
    await blankPage.getByRole('textbox', { name: 't' }).fill('x');
    await blankPage.getByRole('searchbox', { name: 's' }).fill('x');
    await blankPage.getByRole('button', { name: 'Blank' }).click({ trial: true });
    await blankPage.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    await new Promise(resolve => setTimeout(resolve, 200));
    const blankPid = await blankApp.evaluate(() => process.pid);
    const { stdout: blankOut } = await promisify(execFile)(python, [sampler, String(blankPid), '--hosts', String(blankPid)],
      { encoding: 'utf8', windowsHide: true });
    await writeFile(join(report, 'blank-family.json'), JSON.stringify({
      renderer: 'Electron',
      version,
      view: measuredView,
      memory_samples: JSON.parse(blankOut),
    }, null, 2));
  } finally {
    await blankApp?.close();
    blankServer.closeAllConnections?.();
    blankServer.close();
  }

  await writeFile(join(report,mode+'-family.json'),JSON.stringify({renderer:'Electron', version,
    workspace:selectedWorkspace, view:measuredView, memory_samples:samples, ...(corpus && {active_workspace:corpus})},null,2));
} finally {
  try { await closeReferenceDesktop(app); } finally { await provider?.close(); }
}
