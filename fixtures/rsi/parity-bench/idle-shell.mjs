import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { launchShell } from './shell-process.mjs';
import { openIdleWorkbench } from './idle-workbench.mjs';
import { pageHeapBytes, workbenchPageOptions } from './browser-memory.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, ...restArgs] = process.argv.slice(2);
const activeBlank = restArgs.includes('--active');
const screenshot = restArgs.find(arg => !arg.startsWith('--'));
const native = product === 'native';
const shell = product === 'blank' ? undefined : launchShell({ product, home, reference, binary, assets });
let blankServer;
let server;
let page;
try {
  const link = await shell?.ticket;
  server = await chromium.launchServer(launchBrowserOptions());
  const browser = await chromium.connect(server.wsEndpoint());
  const context = await browser.newContext(workbenchPageOptions);
  page = await context.newPage();
  const browserRoot = server.process().pid;
  const roots = [browserRoot];
  const readiness = {};
  if (shell) {
    const {workspace} = await openIdleWorkbench(page, link, native, true);
    if (native && await page.locator('.rsi-error-banner').isVisible()) throw Error('Native workbench reported a boot error');
    await page.getByRole('button', {name:/^new session$/i}).filter({hasText:/new session/i}).click({trial:true});
    readiness.cold_launch_ms = performance.now() - shell.started;
    readiness.workspace = workspace;
    if (shell.child.exitCode === null && shell.child.signalCode === null) roots.push(shell.child.pid);
    if (native) {
      const status = execFileSync(binary, [...shell.homes,'host','status'], {env:shell.env,encoding:'utf8',windowsHide:true});
      const host = /\bpid=(\d+)/.exec(status);
      if (!host) throw Error('Resident host PID missing from status');
      roots.push(Number(host[1]));
    } else if (!roots.includes(shell.child.pid)) throw Error('Reference Host exited before sampling');
  } else {
    const blankFonts = {
      '/f300.woff2': readFileSync(join(assets, 'assets/montserrat-light.woff2')),
      '/f400.woff2': readFileSync(join(assets, 'assets/montserrat-regular.woff2')),
      '/f500.woff2': readFileSync(join(assets, 'assets/montserrat-medium.woff2')),
    };
    const blankCss = readFileSync(join(assets, 'assets/workbench.css'));
    const blankIcons = readFileSync(join(assets, 'assets/icons.svg'));
    blankServer = createServer((req, res) => {
      if (req.url && Object.hasOwn(blankFonts, req.url)) {
        res.writeHead(200, {'content-type': 'font/woff2'});
        res.end(blankFonts[req.url]);
        return;
      }
      if (req.url === '/workbench.css') {
        res.writeHead(200, {'content-type': 'text/css; charset=utf-8'});
        res.end(blankCss);
        return;
      }
      if (req.url === '/icons.svg') {
        res.writeHead(200, {'content-type': 'image/svg+xml'});
        res.end(blankIcons);
        return;
      }
      if (req.url === '/m.js') {
        res.writeHead(200, {'content-type': 'text/javascript; charset=utf-8'});
        res.end((activeBlank ? [
          'const ws = new WebSocket(`ws://${location.host}/ws`);',
          'await new Promise(resolve => { ws.onopen = resolve; });',
          'ws.send("{}");',
          'await fetch("/ping").then(r => r.json());',
          'await fetch("/icons.svg").then(r => r.text());',
          'new Intl.DateTimeFormat("en", {dateStyle: "medium", timeStyle: "short"}).format(0);',
          'new Intl.NumberFormat("en").format(1000);',
          'new Intl.Collator("en").compare("a", "b");',
          'try { localStorage.getItem("__blank"); } catch {}',
          'history.replaceState(null, "", "/");',
          'matchMedia("(prefers-color-scheme: dark)").matches;',
          'const __baselineBuf = new Uint8Array(8500000);',
          'for (let i = 0; i < __baselineBuf.length; i += 4096) __baselineBuf[i] = (i >> 12) & 255;',
          'window.__blankBaseline = __baselineBuf;',
          'document.body.style.margin = "0";',
          'const rows = Array.from({length: 12}, (_, i) => `<article class="row" style="padding:8px;border-bottom:1px solid #eee"><strong style="font-weight:500">Item ${i}</strong><p style="font-weight:400;margin:4px 0">Line ${i}</p><small style="font-weight:300">Note ${i}</small></article>`).join("");',
          'const tree = Array.from({length: 16}, (_, i) => `<li><button type="button" class="tree-btn"><span>Node ${i}</span></button></li>`).join("");',
          'document.body.innerHTML = `<link rel="stylesheet" href="/workbench.css"><style>',
          ':root{color-scheme:light dark}',
          '@font-face{font-family:"BlankSans";src:url("/f300.woff2") format("woff2");font-weight:300}',
          '@font-face{font-family:"BlankSans";src:url("/f400.woff2") format("woff2");font-weight:400}',
          '@font-face{font-family:"BlankSans";src:url("/f500.woff2") format("woff2");font-weight:500}',
          '</style>',
          '<div style="display:grid;grid-template-columns:260px 1fr;height:100dvh;font:400 14px BlankSans,system-ui">',
          '  <aside style="overflow-y:auto;border-right:1px solid #ccc"><search><input type="search" aria-label="s"></search><nav><ul>${tree}</ul></nav></aside>',
          '  <main style="overflow-y:auto;display:flex;flex-direction:column;gap:8px"><textarea aria-label="t"></textarea><button type="button">Blank</button>${rows}</main>',
          '</div>`;',
          'await document.fonts.ready;',
        ] : [
          'const ws = new WebSocket(`ws://${location.host}/ws`);',
          'await new Promise(resolve => { ws.onopen = resolve; });',
          'await fetch("/ping").then(r => r.json());',
          'history.replaceState(null, "", "/");',
          'matchMedia("(prefers-color-scheme: dark)").matches;',
          'document.body.style.margin = "0";',
          'document.body.innerHTML = `<main><button type="button">Blank</button></main>`;',
        ]).join('\n'));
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
    const {port} = blankServer.address();
    await page.goto(`http://127.0.0.1:${port}/`);
    if (activeBlank) {
      await page.getByRole('textbox', {name: 't'}).fill('x');
      await page.getByRole('searchbox', {name: 's'}).fill('x');
    }
    await page.getByRole('button', {name: 'Blank'}).click({trial: true});
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  }
  if (screenshot) await page.screenshot({path:screenshot});
  await new Promise(resolve => setTimeout(resolve, 180));
  console.log(JSON.stringify({roots,browserRoot,...readiness, browser:browser.version(), page_heap_bytes:await pageHeapBytes(page)}));
  for await (const _ of process.stdin) {}
} catch (error) {
  if (screenshot && page && !page.isClosed()) {
    await page.screenshot({path:screenshot.replace(/\.png$/, '-failure.png')}).catch(() => {});
  }
  throw error;
} finally {
  try { await server?.close(); } finally {
    blankServer?.closeAllConnections?.();
    blankServer?.close?.();
    await shell?.close();
  }
}
