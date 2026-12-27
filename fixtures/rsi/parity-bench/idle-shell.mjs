import { execFileSync } from 'node:child_process';
import { readFile } from 'node:fs/promises';
import { measureMemoryFloor, startWorkflowFloor } from './workflow-floor.mjs';
import { createRequire } from 'node:module';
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
let floor;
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
  const sample = async () => {
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
    if (screenshot) await page.screenshot({path:screenshot});
    await new Promise(resolve => setTimeout(resolve, 180));
    console.log(JSON.stringify({roots,browserRoot,...readiness, browser:browser.version(), page_heap_bytes:await pageHeapBytes(page)}));
    for await (const _ of process.stdin) {}
  };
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
    await sample();
  } else {
    floor = await startWorkflowFloor(workbenchPageOptions);
    await page.goto(floor.ticket);
    const corpus = activeBlank && JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
    await measureMemoryFloor(page, corpus, floor.release, sample);
  }
} catch (error) {
  if (screenshot && page && !page.isClosed()) {
    await page.screenshot({path:screenshot.replace(/\.png$/, '-failure.png')}).catch(() => {});
  }
  throw error;
} finally {
  try { await server?.close(); } finally {
    await floor?.close();
    await shell?.close();
  }
}
