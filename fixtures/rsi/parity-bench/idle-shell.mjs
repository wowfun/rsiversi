import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { launchShell } from './shell-process.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, screenshot] = process.argv.slice(2);
const native = product === 'native';
const { child, ticket, homes, env, started, close } = launchShell({ product, home, reference, binary, assets });
let server;
let page;
try {
  const link = await ticket;
  server = await chromium.launchServer(launchBrowserOptions());
  const browser = await chromium.connect(server.wsEndpoint());
  const context = await browser.newContext({ locale: 'en', viewport: {width:1440,height:900}, reducedMotion:'reduce' });
  page = await context.newPage();
  await page.goto(link, {waitUntil:'domcontentloaded'});
  if (native) {
    await page.locator('.rsi-composer-input').waitFor();
    if (await page.locator('.rsi-error-banner').isVisible()) throw Error('Native workbench reported a boot error');
  } else {
    await page.getByRole('button', {name:'Continue',exact:true}).click();
    await page.getByRole('heading', {name:'Get started'}).waitFor({state:'visible'});
    await page.getByRole('button', {name:'Close',exact:true}).click();
  }
  await page.getByRole('button', {name:/^new session$/i}).filter({hasText:/new session/i}).click({trial:true});
  const elapsed = performance.now() - started;
  if (screenshot) await page.screenshot({path:screenshot});
  const browserRoot = server.process().pid;
  const roots = [browserRoot];
  if (child.exitCode === null && child.signalCode === null) roots.push(child.pid);
  if (native) {
    const status = execFileSync(binary, [...homes,'host','status'], {env,encoding:'utf8',windowsHide:true});
    const host = /\bpid=(\d+)/.exec(status);
    if (!host) throw Error('Resident host PID missing from status');
    roots.push(Number(host[1]));
  }
  console.log(JSON.stringify({roots, browserRoot, cold_launch_ms:elapsed, browser:browser.version()}));
  for await (const _ of process.stdin) {}
} catch (error) {
  if (screenshot && page && !page.isClosed()) {
    await page.screenshot({path:screenshot.replace(/\.png$/, '-failure.png')});
  }
  throw error;
} finally {
  try { await server?.close(); } finally { await close(); }
}
