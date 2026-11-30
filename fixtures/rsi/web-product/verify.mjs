import assert from 'node:assert/strict';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { paired } from './paired-env.mjs';
import { verifyPairing } from './pairing.mjs';
import { verifyLocalLaunch } from './local-launch.mjs';
import { startService, waitUntil } from './service.mjs';
import { connectWithDeviceReceipt, disconnectBrowser, typertRpc } from './dsh-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';

const args = process.argv.slice(2);
assert(args.length === 0 || (args.length === 1 && args[0] === '--primary-only'), 'Usage: node verify.mjs [--primary-only]');
const report = process.env.RSI_WEB_REPORT ?? await mkdtemp(join(tmpdir(), 'rsi-web-report-'));
await mkdir(report, { recursive: true });
const assets = process.env.RSI_WEB_ASSETS ?? paired.assets;
const binary = process.env.RSI_WEB_BINARY ?? paired.binary;
assert(binary && assets, 'Supply RSI_WEB_BINARY and RSI_WEB_ASSETS from one paired publication');
const selectedBrowsers = browserNames(process.env.RSI_WEB_BROWSER);
await writeFile(join(report, 'binary.json'), JSON.stringify({ source: binary, sha256: paired.sha256 }));

await writeFile(join(report, 'pairing.json'), JSON.stringify(await verifyPairing(binary, assets), null, 2));
await writeFile(
  join(report, 'local-launch.json'),
  JSON.stringify(
    await verifyLocalLaunch(
      binary,
      assets,
      [['chromium', chromium], ['firefox', firefox]].filter(([name]) => selectedBrowsers.includes(name)),
    ),
    null,
    2,
  ),
);

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!selectedBrowsers.includes(name)) continue;
  const serviceReport = join(report, name);
  await mkdir(serviceReport, { recursive: true });
  const service = await startService({ binary, assets, report: serviceReport });
  const browser = await engine.launch({ headless: true });
  const errors = [];
  const exchanges = [];
  let page;
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    context.on('response', async response => {
      if (!response.url().includes('/api/')) return;
      const headers = await response.allHeaders();
      exchanges.push({ path: new URL(response.url()).pathname, status: response.status(), protocol: headers['x-rsi-http-version'] ?? null });
    });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    const receipt = service.register(`${name} product browser`);
    await connectWithDeviceReceipt(page, service.origin, receipt);
    assert.equal((await context.cookies())[0]?.httpOnly, true);

    // Verify responsive geometry across desktop (1440x900) and mobile (390x844) in light & dark modes.
    for (const [width, height, theme, label] of [
      [1440, 900, 'light', 'wide-light'],
      [390, 844, 'dark', 'narrow-dark'],
    ]) {
      await page.setViewportSize({ width, height });
      await page.emulateMedia({ colorScheme: theme });
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
      assert(overflow <= 1, `${name} ${label} horizontal overflow: ${overflow}`);
      await page.screenshot({ path: join(serviceReport, `${label}.png`) });
    }
    await page.setViewportSize({ width: 1440, height: 900 });

    // Register workspace & create a session through the authenticated DSH gateway, then run a model turn.
    const wsCreated = await typertRpc(page, 'workspace/create', { cwd: service.workspace });
    assert.equal(wsCreated.result?.ok, true, JSON.stringify(wsCreated));

    const created = await typertRpc(page, 'session/create', { cwd: service.workspace });
    assert.equal(created.result?.ok, true, JSON.stringify(created));
    const sessionId = created.result.value.sessionId ?? created.result.value.id;
    assert(typeof sessionId === 'string' && sessionId.length > 0);

    const submitted = await typertRpc(page, 'chat/prompt', {
      sessionId,
      prompt: 'Show a Markdown example',
      attachments: [],
    });
    assert.equal(submitted.result?.ok, true, JSON.stringify(submitted));

    await waitUntil(async () => {
      const state = await typertRpc(page, 'session/state', { sessionId });
      return state.result?.ok && state.result.value?.running === false && service.provider.requests.length >= 1;
    }, 'deterministic turn completion');

    assert.equal(await page.evaluate(() => window.markdownExecuted), undefined, 'untrusted script in markdown never executes');

    // Verify older-turn fork (`atSeq`) preserves lineage without marking ordinary fork as subagent.
    const pageResp = await typertRpc(page, 'session/history', {
      address: { kind: 'session', sessionId },
      maxMessages: 16,
    });
    assert.equal(pageResp.result?.ok, true, JSON.stringify(pageResp));
    const records = pageResp.result.value?.records ?? [];
    assert(records.length > 0, 'expected recorded history events');

    const endTurnRecord = records.findLast(r => r.event?.type === 'turn/end') ?? records.at(-1);
    const forked = await typertRpc(page, 'session/fork', {
      sessionId,
      atSeq: endTurnRecord.event.seq,
    });
    assert.equal(forked.result?.ok, true, JSON.stringify(forked));
    const forkedSessionId = forked.result.value?.sessionId;
    assert(typeof forkedSessionId === 'string' && forkedSessionId.length > 0, JSON.stringify(forked));

    const listed = await typertRpc(page, 'session/list', {});
    assert.equal(listed.result?.ok, true, JSON.stringify(listed));
    const forkedSummary = (listed.result.value?.items ?? []).find(item => item.sessionId === forkedSessionId);
    assert(forkedSummary, 'expected forked session in session/list');
    assert.equal(forkedSummary.parentSessionId, sessionId);
    assert.equal(forkedSummary.origin, undefined);

    const forkedHistory = await typertRpc(page, 'session/history', {
      address: { kind: 'session', sessionId: forkedSessionId },
      maxMessages: 16,
    });
    assert.equal(forkedHistory.result?.ok, true, JSON.stringify(forkedHistory));
    assert((forkedHistory.result.value?.records ?? []).length > 0, 'expected inherited history in forked session');

    await disconnectBrowser(page);
    assert.deepEqual(errors, []);
    await writeFile(join(serviceReport, 'exchanges.json'), JSON.stringify(exchanges, null, 2));
    results.push({ browser: name, version: browser.version(), status: 'passed', requests: service.provider.requests.length });
  } catch (error) {
    await recordTaskFailure(page, serviceReport, { error: String(error), errors, exchanges });
    throw error;
  } finally {
    await browser.close();
    await service.close();
  }
}

await writeFile(join(report, 'results.json'), JSON.stringify({ family: paired.family, results }, null, 2));
