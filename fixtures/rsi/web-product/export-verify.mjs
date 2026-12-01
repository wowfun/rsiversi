import { closePaired, paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { startService, waitUntil } from './service.mjs';
import {
  connectWithDeviceReceipt,
  createWorkspaceSession,
  disconnectBrowser,
  exportSession,
  isSessionSettled,
  launchBrowserOptions,
  submitSessionPrompt,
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
    const { sessionId } = await createWorkspaceSession(page, service.workspace);

    await submitSessionPrompt(page, sessionId, 'Export fixture turn');
    await waitUntil(async () => {
      return service.provider.requests.length >= 1 && (await isSessionSettled(page, sessionId));
    }, 'export turn completion');

    const mdExport = await exportSession(page, sessionId, { format: 'markdown', include: ['header', 'messages'] });
    assert.match(mdExport.text, /Export fixture turn/);

    const jsonExport = await exportSession(page, sessionId, { format: 'json', include: ['header', 'messages'] });
    const parsedJson = JSON.parse(jsonExport.text);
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
