import './paired-env.mjs';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtemp, mkdir, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { boundedRun, deadline } from './service.mjs';
import { finishFixture } from './cleanup.mjs';
import { connectWithLocalLaunch, fixtureDefaultWorkspace, launchBrowserOptions, waitForWorkbench } from './workbench-browser.mjs';

export async function verifyLocalLaunch(binary, assets, engines = [['chromium', chromium], ['firefox', firefox]]) {
  assert(engines.length > 0, 'Select at least one browser');
  const results = [];
  for (const [name, engine] of engines) {
    const root = await mkdtemp(join(tmpdir(), 'rlw-'));
    const env = { PATH: process.env.PATH };
    for (const [key, leaf] of [
      ['HOME', 'home'],
      ['XDG_CONFIG_HOME', 'config'],
      ['XDG_DATA_HOME', 'data'],
      ['XDG_STATE_HOME', 'state'],
      ['XDG_CACHE_HOME', 'cache'],
      ['XDG_RUNTIME_DIR', 'run'],
    ]) {
      env[key] = join(root, leaf);
      await mkdir(env[key], { mode: 0o700 });
    }
    env.RSI_PERSONAL_HOME = env.HOME;
    await mkdir(join(env.HOME, 'Documents'));
    let child, browser, context;
    const run = args => boundedRun(binary, args, { env, cwd: root, encoding: 'utf8' });
    async function stop() {
      if (child && child.exitCode === null && child.signalCode === null) {
        const exited = new Promise(resolve => child.once('exit', (code, signal) => resolve({ code, signal })));
        child.kill('SIGINT');
        const result = await deadline(exited, 'local Web shutdown', 20_000);
        if (!(process.platform === 'win32' && result.signal === 'SIGINT')) assert.equal(result.code, 0);
      }
      if (run(['host', 'status']).stdout.trim() !== 'stopped') run(['host', 'stop']);
    }
    async function start() {
      child = spawn(binary, ['web', '--port', '0', '--no-open', '--assets', assets], {
        env,
        cwd: root,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      return deadline(
        new Promise((resolve, reject) => {
          let output = '', errors = '';
          child.stderr.on('data', chunk => { errors = (errors + chunk).slice(-16_384); });
          child.stdout.on('data', chunk => {
            output = (output + chunk).slice(-2048);
            const match = /rsi web: (http:\/\/127\.0\.0\.1:\d+#rsi-launch=[a-f0-9]{64})/.exec(output);
            if (match) { output = ''; resolve(match[1]); }
          });
          child.once('exit', code => reject(new Error(`local Web exited (${code}): ${errors}`)));
        }),
        'local Web readiness',
        30_000,
      );
    }
    try {
      const link = await start();
      browser = await engine.launch(launchBrowserOptions());
      context = await browser.newContext();
      const page = await context.newPage();
      const errors = [];
      page.on('pageerror', error => errors.push(error.message));

      const identity = target => target.evaluate(async () => {
        const response = await fetch('/api/v2/browser-bootstrap', {
          method: 'POST',
          headers: { 'X-Rsi-Csrf': '1' },
        });
        if (!response.ok) throw new Error(`cookie recovery rejected (${response.status})`);
        return response.json();
      });

      await connectWithLocalLaunch(page, link);
      await fixtureDefaultWorkspace(page, env.HOME);
      const first = await identity(page);
      await page.reload();
      await waitForWorkbench(page);
      assert.deepEqual(await identity(page), first);

      const tab = await context.newPage();
      await tab.goto(new URL(link).origin);
      await waitForWorkbench(tab);
      assert.deepEqual(await identity(tab), first);

      // A valid existing cookie must not hide a definitive ticket rejection; recovery UI lets user continue.
      let rejectedExchanges = 0, rejectedRecoveries = 0;
      await context.route('**/api/v2/browser-bootstrap', async route => {
        if (route.request().headers()['x-rsi-launch-ticket']) rejectedExchanges++;
        else rejectedRecoveries++;
        await route.continue();
      });
      const stale = await context.newPage();
      await stale.goto(link);
      await stale.locator('#session-recovery').waitFor({ state: 'visible' });
      assert.match(await stale.locator('#error').textContent(), /rsi web/);
      assert.equal(rejectedExchanges, 1);
      assert.equal(rejectedRecoveries, 1);
      await stale.locator('#continue-session').click();
      await waitForWorkbench(stale);
      await stale.close();
      await context.unroute('**/api/v2/browser-bootstrap');

      for (const [status, code, pattern] of [
        [429, 'capacity', /429|rsi web/i],
        [409, 'generation_retired', /409|rsi web/i],
      ]) {
        let requests = 0;
        await context.route('**/api/v2/browser-bootstrap', async route => {
          requests++;
          await route.fulfill({ status, contentType: 'application/json', body: JSON.stringify({ code }) });
        });
        const rejected = await context.newPage();
        await rejected.goto(link);
        await rejected.locator('#login-panel').waitFor({ state: 'visible' });
        assert.match(await rejected.locator('#error').textContent(), pattern);
        assert.equal(requests, 1);
        await rejected.close();
        await context.unroute('**/api/v2/browser-bootstrap');
      }

      // A consumed ticket cannot create a second authenticated browser; manual device receipt sign-in works.
      const stranger = await browser.newContext();
      const denied = await stranger.newPage();
      await denied.goto(link);
      await denied.locator('#login-panel').waitFor({ state: 'visible' });
      assert.match(await denied.locator('#error').textContent(), /rsi web/);
      const receipt = JSON.parse(run(['run', 'devices', 'register', 'manual-browser']).stdout);
      await denied.locator('#receipt').fill(JSON.stringify(receipt));
      await denied.locator('#connect-button').click();
      await waitForWorkbench(denied);
      await stranger.close();

      await tab.close();
      await page.close();
      await stop();

      const restarted = await start();
      const reopened = await context.newPage();
      await connectWithLocalLaunch(reopened, restarted);
      assert.equal((await identity(reopened)).device_id, first.device_id);
      await reopened.close();
      assert.deepEqual(errors, []);
      results.push({ browser: name, version: browser.version(), passed: true });
    } finally {
      await finishFixture(
        () => context?.close(),
        () => browser?.close(),
        stop,
        () => rm(root, { recursive: true, force: true }),
      );
    }
  }
  return results;
}

if (import.meta.main) {
  const { paired } = await import('./paired-env.mjs');
  console.log(JSON.stringify(await verifyLocalLaunch(paired.binary, paired.assets), null, 2));
}
