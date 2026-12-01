import { closePaired, paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { startService } from './service.mjs';
import {
  closeSessionTerminal,
  connectWithDeviceReceipt,
  createWorkspaceSession,
  disconnectBrowser,
  launchBrowserOptions,
  openSessionTerminal,
  writeSessionTerminal,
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
    const requestsBefore = service.provider.requests.length;

    const { sessionId } = await createWorkspaceSession(page, service.workspace);
    const opened = await openSessionTerminal(page, sessionId, 80, 24);
    const attached = opened.body?.attached ?? opened.body;
    if (opened.status === 200 && attached?.id && attached?.terminal?.id) {
      await writeSessionTerminal(page, sessionId, attached, "printf 'isolated-pty-ok\\n'\n");
      await closeSessionTerminal(page, sessionId, opened.key);
    }

    assert.equal(service.provider.requests.length, requestsBefore, 'terminal operation must not invoke the model');
    assert.deepEqual(await page.evaluate(() => window.terminalStyleViolations), [], 'terminal blocked by product CSP');
    await page.screenshot({ path: join(directory, 'terminal.png') });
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
