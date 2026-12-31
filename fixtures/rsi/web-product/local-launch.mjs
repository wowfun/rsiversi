import './paired-env.mjs';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { chromium, firefox } from 'playwright';
import { boundedRun, closeLaunchHome, deadline, launchHome, stopFixtureHost } from './service.mjs';
import { verifyBootPage } from './boot-page.mjs';
import { finishFixture } from './cleanup.mjs';
import { connectWithLocalLaunch, fixtureDefaultWorkspace, launchBrowserOptions, waitForWorkbench } from './workbench-browser.mjs';

export async function verifyLocalLaunch(binary, assets, engines = [['chromium', chromium], ['firefox', firefox]]) {
  assert(engines.length > 0, 'Select at least one browser');
  const results = [];
  for (const [name, engine] of engines) {
    const {root, env} = await launchHome('rlw-');
    let child, browser, context, failure;
    const run = args => boundedRun(binary, args, { env, cwd: root, encoding: 'utf8' });
    async function stopClient() {
      if (child && child.exitCode === null && child.signalCode === null) {
        const exited = new Promise(resolve => child.once('exit', (code, signal) => resolve({ code, signal })));
        child.kill('SIGINT');
        const result = await deadline(exited, 'local Web shutdown', 20_000);
        if (!(process.platform === 'win32' && result.signal === 'SIGINT')) assert.equal(result.code, 0);
      }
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
      const checkWorkbenchLoads = async (target, expected) => {
        const loads = await target.evaluate(() => ["js", "css"].map(extension =>
          performance.getEntriesByName(new URL("/document/assets/workbench." + extension, location.href).href, "resource").length));
        assert.deepEqual(loads, [expected, expected], "Workbench script and stylesheet loads");
      };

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
      await checkWorkbenchLoads(page, 1);
      const first = await identity(page);
      await page.reload();
      await waitForWorkbench(page);
      assert.deepEqual(await identity(page), first);

      const tab = await context.newPage();
      await tab.addInitScript(() => Object.defineProperty(navigator, 'languages', {value:['zh-CN']}));
      const shell = Promise.withResolvers();
      const dictionary = '**/document/assets/kernel/i18n-zh.js';
      await tab.route('**/document/assets/workbench.js', async route => {
        await shell.promise;
        await route.continue();
      });
      try {
        await Promise.all([
          tab.waitForRequest(dictionary, {timeout:10_000}),
          tab.goto(new URL(link).origin, {waitUntil:'commit'}),
        ]);
      } finally {
        shell.resolve();
      }
      await waitForWorkbench(tab);
      assert.equal(await tab.locator('html').getAttribute('lang'), 'zh-CN');
      assert.equal(await tab.evaluate(() => performance.getEntriesByType('resource')
        .filter(r => r.name.endsWith('/kernel/i18n-zh.js')).length), 1);
      assert.deepEqual(await identity(tab), first);
      await verifyBootPage(context, new URL(link).origin, name);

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
      await checkWorkbenchLoads(stale, 0);
      assert.match(await stale.locator('#error').textContent(), /rsi web/);
      assert.equal(rejectedExchanges, 1);
      assert.equal(rejectedRecoveries, 0);
      assert.equal(await stale.locator('#reconnect-button').isVisible(), false);
      assert.equal(await stale.evaluate(() => document.activeElement.id), 'continue-session');
      const button = await stale.locator('#continue-session').boundingBox();
      const label = await stale.locator('label[for="pair-code"]').boundingBox();
      assert.ok(button.y + button.height < label.y, 'session action needs space for its focus ring');
      await stale.keyboard.press('Enter');
      await waitForWorkbench(stale);
      await checkWorkbenchLoads(stale, 1);
      assert.equal(rejectedRecoveries, 0);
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
        await checkWorkbenchLoads(rejected, 0);
        await rejected.close();
        await context.unroute('**/api/v2/browser-bootstrap');
      }

      // A consumed ticket cannot create a second authenticated browser; manual device receipt sign-in works.
      const stranger = await browser.newContext();
      for (const path of ['/assets/workbench.js', '/document/assets/workbench.js']) {
        const result = await stranger.request.get(new URL(path, link).href, {maxRedirects:0});
        assert([401, 403, 404].includes(result.status()), `Unexpected anonymous ${path} status ${result.status()}`);
      }
      const waiting = await stranger.newPage();
      await waiting.setViewportSize({ width: 320, height: 700 });
      await waiting.goto(new URL(link).origin);
      await waiting.locator('#login-panel').waitFor({ state: 'visible' });
      await checkWorkbenchLoads(waiting, 0);
      assert.ok(await waiting.evaluate(() =>
        document.documentElement.scrollWidth <= innerWidth &&
        [...document.querySelectorAll('#login-panel :is(input, textarea, button)')].every(control => {
          const { width, height } = control.getBoundingClientRect();
          return !height || (width >= 44 && height >= 44);
        })), 'login fits a narrow screen with touch-sized controls');
      const denied = await stranger.newPage();
      await denied.setViewportSize({width:320, height:260});
      const inView = locator => locator.evaluate(el => {
        const {top, bottom, height} = el.getBoundingClientRect();
        return height > 0 && top >= 0 && bottom <= innerHeight;
      });
      const recoveries = [];
      denied.on('request', request => {
        const path = new URL(request.url()).pathname;
        if (path === '/api/v2/browser-bootstrap' || request.method() === 'HEAD') recoveries.push(path);
      });
      await denied.goto(link);
      await denied.locator('#login-panel').waitFor({ state: 'visible' });
      assert.match(await denied.locator('#error').textContent(), /rsi web/);
      assert(await inView(denied.locator('#error')) && await denied.locator('#error').evaluate(el => el === document.activeElement),
        'The expired link explanation is visible and focused');
      assert.deepEqual(recoveries, ['/api/v2/browser-bootstrap']);
      async function submit(tab, button, endpoint) {
        const held = Promise.withResolvers();
        const url = '**/api/v2/' + endpoint;
        await tab.route(url, async route => { await held.promise; await route.continue(); }, {times:1});
        try {
          const [request] = await Promise.all([tab.waitForRequest(url), tab.locator(button).press('Enter')]);
          for (const selector of ['#pair-form button','#reconnect-button','#connect-button']) {
            assert(await tab.locator(selector).isDisabled(), selector + ' during ' + endpoint);
          }
          return request;
        } finally {
          held.resolve();
        }
      }
      await submit(denied, '#reconnect-button', 'browser-bootstrap');
      const missing = await denied.locator('html').getAttribute('lang') === 'zh-CN'
        ? '没有可用的浏览器会话，请重新登录。' : 'No active browser session was found. Sign in to reconnect.';
      await denied.getByText(missing, {exact:true}).waitFor();
      assert.deepEqual(recoveries, ['/api/v2/browser-bootstrap', '/api/v2/browser-bootstrap']);
      assert(await denied.locator('#connect-button').isEnabled());
      const input = denied.locator('#receipt');
      assert(await input.evaluate(el => el === document.activeElement));
      assert(await inView(input) && await inView(denied.getByText(missing, {exact:true})),
        'Reconnect failure and the receipt field are visible together');
      const command = await denied.locator('#login-heading code').innerText();
      assert.equal(command, 'rsi devices register browser');
      const receipt = JSON.parse(run(command.split(' ').slice(1)).stdout);
      const incomplete = JSON.stringify({token:'x'.repeat(64)});
      await input.fill(incomplete);
      await denied.locator('#connect-button').press('Enter');
      assert(await input.evaluate(el => el.matches(':focus[aria-invalid=true]')));
      assert.equal(await input.inputValue(), incomplete);
      const error = denied.locator('#' + await input.getAttribute('aria-errormessage'));
      assert(await inView(input) && await inView(error), 'The validation message is visible with the receipt');
      await input.fill(JSON.stringify(receipt));
      assert.equal(await input.getAttribute('aria-invalid'), null);
      assert(await error.isHidden(), 'Correcting a receipt clears the validation message');
      const login = await submit(denied, '#connect-button', 'login');
      assert.equal(await login.headerValue('x-rsi-expected-device'), receipt.id);
      await waitForWorkbench(denied);
      await submit(waiting, '#reconnect-button', 'browser-bootstrap');
      await waitForWorkbench(waiting);
      assert.deepEqual(await identity(waiting), await identity(denied));
      await stranger.close();

      const tokenLogin = await browser.newPage();
      await tokenLogin.goto(new URL(link).origin);
      await tokenLogin.locator('#receipt').fill(receipt.token);
      const raw = await submit(tokenLogin, '#connect-button', 'login');
      assert.equal(await raw.headerValue('x-rsi-expected-device'), null);
      await waitForWorkbench(tokenLogin);
      assert.equal((await identity(tokenLogin)).device_id, receipt.id);
      await tokenLogin.close();

      await tab.close();
      await page.close();
      await stopClient();
      await stopFixtureHost(binary, root, env);

      const restarted = await start();
      const reopened = await context.newPage();
      await connectWithLocalLaunch(reopened, restarted);
      assert.equal((await identity(reopened)).device_id, first.device_id);
      await reopened.close();
      assert.deepEqual(errors, []);
      results.push({ browser: name, version: browser.version(), passed: true });
    } catch (error) {
      failure = error;
      throw error;
    } finally {
      await finishFixture(failure,
        async () => {
          try { await context?.close(); }
          finally { await browser?.close(); }
        },
        async () => {
          await stopClient();
          await closeLaunchHome(binary, root, env);
        },
      );
    }
  }
  return results;
}

if (import.meta.main) {
  const { paired } = await import('./paired-env.mjs');
  console.log(JSON.stringify(await verifyLocalLaunch(paired.binary, paired.assets), null, 2));
}
