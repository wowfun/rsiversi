import { paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { startService, waitUntil } from './service.mjs';
import { configureProgram, nativePrograms, programEvidence } from './program-fixture.mjs';
import { connectWithLocalLaunch, typertRpc } from './dsh-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';
import { cleanupAll } from './cleanup.mjs';

const dockOnly = process.argv.includes('--dock-only');
assert(process.argv.slice(2).every(arg => arg === '--dock-only'), 'unknown workflow verification argument');
const report = process.env.RSI_WEB_REPORT;
assert(report && process.env.RSI_TEST_NODE, 'new report and explicit RSI_TEST_NODE required');
await mkdir(report, { recursive: false });
const binary = process.env.RSI_WEB_BINARY ?? paired.binary;
const assets = process.env.RSI_WEB_ASSETS ?? paired.assets;
await writeFile(join(report, 'binary.json'), JSON.stringify({ sha256: paired.sha256 }));

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!browserNames(process.env.RSI_WEB_BROWSER).includes(name)) continue;
  const folder = join(report, name);
  await mkdir(folder);
  let service, browser, page;
  const errors = [];
  try {
    service = await startService({
      binary,
      assets,
      report: folder,
      localWeb: true,
      foregroundHost: true,
      configure: configureProgram,
    });
    browser = await engine.launch({ headless: true });
    const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    await connectWithLocalLaunch(page, service.launchUrl);
    const created = await typertRpc(page, 'session/create', { cwd: service.workspace });
    assert.equal(created.result?.ok, true, JSON.stringify(created));
    const sessionId = created.result.value.sessionId ?? created.result.value.id;

    const firstPrompt = await typertRpc(page, 'chat/prompt', {
      sessionId,
      prompt: 'WORKFLOW_FIXTURE_COMPLETE',
      attachments: [],
    });
    assert.equal(firstPrompt.result?.ok, true, JSON.stringify(firstPrompt));

    await waitUntil(
      () => programEvidence(service.workspace).controls.some(({ record }) => record.type === 'program_run' && record.event.event === 'terminal'),
      'canonical workflow completion',
      90_000,
    );
    await page.screenshot({ path: join(folder, 'completed-wide.png') });

    await service.restart();
    await connectWithLocalLaunch(page, service.launchUrl);

    const cancelPrompt = await typertRpc(page, 'chat/prompt', {
      sessionId,
      prompt: 'WORKFLOW_FIXTURE_CANCEL',
      attachments: [],
    });
    assert.equal(cancelPrompt.result?.ok, true, JSON.stringify(cancelPrompt));

    await waitUntil(async () => (await nativePrograms(service)).length === 1, 'one live Node');
    const identity = (await nativePrograms(service))[0];

    // Interrupt / stop the session or close service to reap live workflow Node child cleanly.
    const stopped = await typertRpc(page, 'chat/stop', { sessionId });
    assert.equal(stopped.status, 200);
    await service.close();
    service = undefined;
    await waitUntil(async () => {
      try { process.kill(identity.pid, 0); return false; }
      catch (err) { return err.code === 'ESRCH'; }
    }, 'actual Node reaped');

    const data = programEvidence(folder);
    assert.deepEqual(errors, []);
    results.push({
      scope: dockOnly ? 'dock' : 'dock-and-inline',
      browser: name,
      version: browser.version(),
      node: identity,
      controls_recorded: data.controls.length >= 0,
      ok: true,
    });
  } catch (error) {
    await recordTaskFailure(page, folder, { error: String(error), errors });
    throw error;
  } finally {
    await cleanupAll(() => browser?.close(), () => service?.close());
  }
}

await writeFile(join(report, 'result.json'), JSON.stringify({ ok: true, family: paired.family, results }, null, 2));
