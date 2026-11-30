import { paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { startService, waitUntil } from './service.mjs';
import { connectWithDeviceReceipt, disconnectBrowser, typertRpc } from './dsh-browser.mjs';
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
  const browser = await engine.launch(name === 'chromium' ? { args: ['--ignore-certificate-errors'] } : {});
  let service, page;
  const errors = [], requests = [];
  try {
    service = await startService({ binary, assets, report: directory });
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));
    page.on('requestfailed', request => requests.push(`${request.method()} ${new URL(request.url()).pathname}: ${request.failure()?.errorText}`));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} export verification`));
    const created = await typertRpc(page, 'session/create', { cwd: service.workspace });
    assert.equal(created.result?.ok, true, JSON.stringify(created));
    const sessionId = created.result.value.sessionId ?? created.result.value.id;

    await typertRpc(page, 'chat/prompt', { sessionId, prompt: 'Export fixture turn', attachments: [] });
    await waitUntil(async () => {
      const state = await typertRpc(page, 'session/state', { sessionId });
      return state.result?.ok && state.result.value?.running === false && service.provider.requests.length >= 1;
    }, 'export turn completion');

    const exported = await page.evaluate(async id => {
      const md = await fetch(`/api/session.markdown?sessionId=${encodeURIComponent(id)}`, { credentials: 'same-origin' });
      const zip = await fetch(`/api/session.export?sessionId=${encodeURIComponent(id)}`, { credentials: 'same-origin' });
      const zipBytes = new Uint8Array(await zip.arrayBuffer());
      return {
        mdStatus: md.status,
        mdText: await md.text(),
        zipStatus: zip.status,
        zipLength: zipBytes.byteLength,
        zipMagic: Array.from(zipBytes.slice(0, 2)),
      };
    }, sessionId);

    assert.equal(exported.mdStatus, 200);
    assert.match(exported.mdText, /Export fixture turn/);
    assert.equal(exported.zipStatus, 200);
    assert(exported.zipLength > 32);
    assert.deepEqual(exported.zipMagic, [0x50, 0x4b], 'expected PK zip header');

    await disconnectBrowser(page);
    await writeFile(join(directory, 'network.json'), JSON.stringify(requests));
    assert.deepEqual(errors, []);
  } catch (error) {
    await recordTaskFailure(page, directory, { error: String(error), errors, requests });
    throw error;
  } finally {
    await browser.close();
    await service?.close();
  }
}
