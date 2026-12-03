import { spawn, execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { once } from 'node:events';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, screenshot] = process.argv.slice(2);
const native = product === 'native';
const homes = ['config', 'data', 'cache', 'state', 'tmp'].flatMap(name => [`--${name}-home`, join(home, name)]);
const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
  /^(PATH|PATHEXT|SYSTEMROOT|WINDIR|COMSPEC|TEMP|TMP|TMPDIR|LANG)$/i.test(key)));
env.HOME = home;
if (process.platform === 'win32') {
  env.USERPROFILE = home;
  env.APPDATA = join(home, 'AppData', 'Roaming');
  env.LOCALAPPDATA = join(home, 'AppData', 'Local');
}
if (!native) {
  env.DSH_HOME = home;
  if (process.env.NODE_PATH) env.NODE_PATH = process.env.NODE_PATH;
}
const command = native ? binary : process.execPath;
const args = native ? [...homes, 'web', '--port', '0', '--no-open', '--assets', assets]
  : [join(reference, 'apps/cli/lib/bin.js'), '--profile', 'web', '--no-open', '--port', '0'];
const started = performance.now();
const commandOptions = { env, cwd: home, windowsHide: true };
if (native) execFileSync(binary, [...homes, 'config', 'init'], { ...commandOptions, stdio: ['ignore', 'ignore', 'pipe'] });
const child = spawn(command, args, { env, cwd: home, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
const exited = once(child, 'exit');
const ticket = new Promise((resolve, reject) => {
  let lastDiagnostic = '';
  const timer = setTimeout(() => reject(Error(`${product} did not print its launch link within five minutes. ${lastDiagnostic}`)), 300_000);
  const end = code => { clearTimeout(timer); reject(Error(`${product} exited (${code}) before launch. ${lastDiagnostic}`)); };
  child.once('exit', end);
  for (const stream of [child.stdout, child.stderr]) {
    createInterface({ input: stream }).on('line', line => {
      const link = /(?:rsi|dsh) web: (https?:\/\/\S+)/.exec(line);
      if (!link) {
        const safe = line.replace(/https?:\/\/\S+|[a-zA-Z0-9_+=/-]{32,}/g, '[redacted]');
        lastDiagnostic = (lastDiagnostic + '\n' + safe).slice(-2048);
      }
      if (link) { clearTimeout(timer); child.removeListener('exit', end); resolve(link[1]); }
    });
  }
});
let server;
let page;
let launched = false;
try {
  const link = await ticket;
  launched = true;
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
  try { await server?.close(); } finally {
    const cleanupErrors = [];
    try {
      if (native) {
        for (const owner of ['web', 'host']) {
          try {
            execFileSync(binary, [...homes, owner, 'stop'], { ...commandOptions, stdio: 'ignore', timeout: 30_000 });
          } catch (error) {
            if (launched) cleanupErrors.push(Error(`Could not stop the measured ${owner} (status ${error.status})`));
          }
        }
      }
    } finally {
      if (child.exitCode === null && child.signalCode === null) child.kill();
      await exited;
    }
    if (cleanupErrors.length) throw new AggregateError(cleanupErrors, 'Benchmark process shutdown failed');
  }
}
