import { closePaired, paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { startService, waitUntil } from './service.mjs';
import {
  attachSession,
  connectWithDeviceReceipt,
  disconnectBrowser,
  launchBrowserOptions,
  protocols,
  registerWorkspace,
  rsiStream,
  waitForWorkbench,
} from './workbench-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';

const report = process.env.RSI_WEB_REPORT;
const assets = process.env.RSI_WEB_ASSETS ?? paired.assets;
const binary = process.env.RSI_WEB_BINARY ?? paired.binary;
assert(report && assets && binary, 'explicit isolated inputs required');
await mkdir(report, { recursive: true });
await writeFile(join(report, 'binary.json'), JSON.stringify({ sha256: paired.sha256 }));

for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!browserNames(process.env.RSI_WEB_BROWSER).includes(name)) continue;
  const directory = join(report, name);
  await mkdir(directory, { recursive: true });
  const browser = await engine.launch(launchBrowserOptions(name === 'chromium' ? { args: ['--ignore-certificate-errors'] } : {}));
  let service, context, page;
  const errors = [], requests = [];
  try {
    service = await startService({ binary, assets, report: directory });
    context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));
    page.on('requestfailed', request => requests.push(`${request.method()} ${new URL(request.url()).pathname}: ${request.failure()?.errorText}`));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} export verification`));
    const ws = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('select[aria-label="Workspace"]').selectOption(ws.id);

    await page.locator('button[data-action="new-session"]').click();
    const activeItem = page.locator('.rsi-session-item.is-active');
    await activeItem.waitFor({ state: 'visible' });
    const sessionId = await activeItem.getAttribute('data-session-id');
    assert(sessionId, 'expected active session id');

    await page.locator('textarea[name="prompt"]').fill('Export fixture turn');
    await page.locator('button[data-action="send-prompt"]').click();
    await waitUntil(async () => {
      const txt = await page.locator('.rsi-entry-assistant').first().textContent().catch(() => '');
      return service.provider.requests.length >= 1 && txt.includes('Export fixture turn');
    }, 'export turn DOM completion');

    // Trigger both Markdown and JSON exports via the mounted Topbar controls and verify saved download bytes + SHA-256!
    const mdDownloadPromise = page.waitForEvent('download');
    await page.locator('button[data-action="export-markdown"]').click();
    const mdDownload = await mdDownloadPromise;
    const mdPath = join(directory, mdDownload.suggestedFilename());
    await mdDownload.saveAs(mdPath);
    const mdBytes = await readFile(mdPath);
    assert(mdBytes.length > 0, 'expected non-empty downloaded Markdown export');
    assert(mdBytes.toString('utf8').includes('Export fixture turn'), 'expected prompt text in downloaded Markdown export');

    const jsonDownloadPromise = page.waitForEvent('download');
    await page.locator('button[data-action="export-json"]').click();
    const jsonDownload = await jsonDownloadPromise;
    const jsonPath = join(directory, jsonDownload.suggestedFilename());
    await jsonDownload.saveAs(jsonPath);
    const jsonBytes = await readFile(jsonPath);
    assert(jsonBytes.length > 0, 'expected non-empty downloaded JSON export');
    assert.equal(await page.locator('.rsi-error-banner:not([hidden])').count(), 0, 'export UI must complete without errors');

    // Byte-level mux stream conformance oracle (`start` -> `chunk*` -> `complete` + SHA-256) compared against actual downloaded file!
    const { target } = await attachSession(page, sessionId);
    const frames = await rsiStream(page, protocols.session, 'session', 'export', 1, {
      target,
      input: { format: 'json', include: ['header', 'messages'] },
    });
    const events = frames.map(f => f?.body ?? f);
    assert.equal(events[0]?.type, 'start');
    assert.equal(events.at(-1)?.type, 'complete');
    const fullText = events.slice(1, -1).map(e => e.text).join('');
    assert.equal(createHash('sha256').update(fullText, 'utf8').digest('hex'), events.at(-1).sha256);
    assert.equal(
      createHash('sha256').update(jsonBytes).digest('hex'),
      events.at(-1).sha256,
      'downloaded JSON file SHA-256 must match exact Session export digest',
    );
    const parsedJson = JSON.parse(jsonBytes.toString('utf8'));
    assert(Array.isArray(parsedJson.messages) && parsedJson.messages.length > 0, 'expected exported JSON messages');

    await disconnectBrowser(page);
    await writeFile(join(directory, 'network.json'), JSON.stringify(requests));
    assert.deepEqual(errors, []);
  } catch (error) {
    await recordTaskFailure(page, directory, { error: String(error), errors, requests });
    throw error;
  } finally {
    await context?.close().catch(() => {});
    await browser.close();
    await service?.close();
  }
}
await closePaired();
