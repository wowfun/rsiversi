import { closePaired, paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { startService, waitUntil } from './service.mjs';
import {
  connectWithDeviceReceipt,
  disconnectBrowser,
  isSessionSettled,
  launchBrowserOptions,
  registerWorkspace,
  waitForWorkbench,
} from './workbench-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';

const report = process.env.RSI_WEB_REPORT, assets = process.env.RSI_WEB_ASSETS, binary = process.env.RSI_WEB_BINARY;
assert(report && assets && binary, 'explicit isolated inputs required');
await mkdir(report, { recursive: true });
await writeFile(join(report, 'binary.json'), JSON.stringify({ sha256: paired.sha256 }));

for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!browserNames(process.env.RSI_WEB_BROWSER).includes(name)) continue;
  const directory = join(report, name);
  await mkdir(directory, { recursive: true });
  const browser = await engine.launch(launchBrowserOptions());
  let service, context, page;
  const errors = [];
  try {
    service = await startService({ binary, assets, report: directory });
    context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));
    await page.addInitScript(() => {
      window.terminalStyleViolations = [];
      document.addEventListener('securitypolicyviolation', event => {
        if (event.effectiveDirective.startsWith('style-src')) {
          window.terminalStyleViolations.push({ directive: event.effectiveDirective, source: event.sourceFile });
        }
      });
    });

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} terminal verification`));
    const ws = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('select[aria-label="Workspace"]').selectOption(ws.id);

    // Publish the isolated terminal Session first (PTY creation requires a persisted Session),
    // then verify all terminal operations run strictly through the mounted UI without invoking the model.
    await page.locator('button[data-action="new-session"]').click();
    const activeItem = page.locator('.rsi-session-item.is-active');
    await activeItem.waitFor({ state: 'visible' });
    const sessionId = await activeItem.getAttribute('data-session-id');
    assert(sessionId, 'expected active session id');

    await page.locator('textarea[name="prompt"]').fill('Publish the isolated terminal Session');
    await page.locator('button[data-action="send-prompt"]').click();
    await waitUntil(
      async () =>
        (await isSessionSettled(page, sessionId)) &&
        (await page.locator('.rsi-entry-assistant').first().textContent().catch(() => '')).includes(
          'Publish the isolated terminal Session',
        ),
      'isolated terminal Session publication',
    );

    const requestsBefore = service.provider.requests.length;

    await page.locator('button[data-dock-tab="terminal"]').click();
    await page.locator('button[data-action="close-terminal"]').waitFor({ state: 'visible' });

    await page.locator('input[name="terminal-command"]').fill("printf 'isolated-pty-ok\\n'");
    await page.locator('.rsi-terminal-form button[type="submit"]').click();

    await waitUntil(async () => {
      const out = await page.locator('[data-testid="terminal-output"]').textContent().catch(() => '');
      return out.includes('isolated-pty-ok');
    }, 'rendered terminal output');

    // Keep terminal open for the visual screenshot before verifying clean teardown!
    await page.screenshot({ path: join(directory, 'terminal.png') });

    await page.locator('button[data-action="close-terminal"]').click();
    await page.locator('button[data-action="open-terminal"]').waitFor({ state: 'visible' });

    assert.equal(service.provider.requests.length, requestsBefore, 'terminal operation must not invoke the model');
    assert.deepEqual(await page.evaluate(() => window.terminalStyleViolations), [], 'terminal blocked by product CSP');
    await disconnectBrowser(page);
    assert.deepEqual(errors, []);
    await writeFile(
      join(directory, 'result.json'),
      JSON.stringify({ status: 'passed', browser: browser.version(), terminal_model_requests: 0 }, null, 2),
    );
  } catch (error) {
    await recordTaskFailure(page, directory, { error: String(error), errors });
    throw error;
  } finally {
    await context?.close().catch(() => {});
    await browser.close();
    await service?.close();
  }
}
await closePaired();
