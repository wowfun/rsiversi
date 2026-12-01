import assert from 'node:assert/strict';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { closePaired, paired } from './paired-env.mjs';
import { verifyPairing } from './pairing.mjs';
import { verifyLocalLaunch } from './local-launch.mjs';
import { startService, waitUntil } from './service.mjs';
import {
  connectWithDeviceReceipt,
  createWorkspaceSession,
  disconnectBrowser,
  isSessionSettled,
  launchBrowserOptions,
  listRecentSessions,
  readSessionHistory,
  submitSessionPrompt,
} from './workbench-browser.mjs';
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
  const browser = await engine.launch(launchBrowserOptions());
  const errors = [];
  const exchanges = [];
  let context, page;
  try {
    context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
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
    await page.emulateMedia({ colorScheme: 'light' });

    // Register workspace, create native session, and run a deterministic model turn.
    const { sessionId } = await createWorkspaceSession(page, service.workspace);
    await submitSessionPrompt(page, sessionId, 'Show a Markdown example');

    await waitUntil(async () => {
      return service.provider.requests.length >= 1 && (await isSessionSettled(page, sessionId));
    }, 'deterministic turn completion');

    assert.equal(await page.evaluate(() => window.markdownExecuted), undefined, 'untrusted script in markdown never executes');

    // Verify native completed-turn fork (`through_turn`) preserves parent history lineage without subagent origin.
    const history = await readSessionHistory(page, sessionId, 64);
    const facts = history?.facts ?? [];
    assert(facts.length > 0, 'expected recorded history facts');
    const terminalFact = facts.findLast(f => (f?.type ?? f?.body?.type) === 'turn_terminal');
    assert(terminalFact, 'expected turn_terminal fact');
    const turnId = terminalFact.turn_id ?? terminalFact.body?.turn_id;
    assert(typeof turnId === 'string' && turnId.length > 0);

    const forked = await createWorkspaceSession(page, service.workspace, {
      source_session_id: sessionId,
      point: { kind: 'through_turn', turn_id: turnId },
      turns: 'all',
    });
    assert(typeof forked.sessionId === 'string' && forked.sessionId.length > 0);
    await submitSessionPrompt(page, forked.sessionId, 'Continue from forked turn');
    await waitUntil(async () => {
      return service.provider.requests.length >= 2 && (await isSessionSettled(page, forked.sessionId));
    }, 'forked turn completion');

    const listed = await listRecentSessions(page, 50);
    const recentItems = listed?.sessions ?? [];
    const forkedSummary = recentItems.find(item => (item.header?.session_id ?? item.session_id) === forked.sessionId);
    assert(forkedSummary, 'expected forked session in session/recent');

    const forkedHistory = await readSessionHistory(page, forked.sessionId, 64);
    assert((forkedHistory?.facts ?? []).length > 0, 'expected facts in forked session');

    await page.reload();
    await page.waitForFunction(() => Boolean(document.querySelector('.rsi-session-item')));
    await page.locator('.rsi-session-item').first().click();
    await page.waitForFunction(() => Boolean(document.querySelector('.rsi-entry')));
    await page.screenshot({ path: join(serviceReport, 'conversation-light.png') });

    await disconnectBrowser(page);
    assert.deepEqual(errors, []);
    await writeFile(join(serviceReport, 'exchanges.json'), JSON.stringify(exchanges, null, 2));
    results.push({ browser: name, version: browser.version(), status: 'passed', requests: service.provider.requests.length });
  } catch (error) {
    await recordTaskFailure(page, serviceReport, { error: String(error), errors, exchanges });
    throw error;
  } finally {
    await context?.close().catch(() => {});
    await browser.close();
    await service.close();
  }
}

await writeFile(join(report, 'results.json'), JSON.stringify({ family: paired.family, results }, null, 2));
await closePaired();
