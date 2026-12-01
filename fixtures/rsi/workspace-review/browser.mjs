import { closePaired, paired } from '../web-product/paired-env.mjs';
import { liveLimits, readDeepseekKey, deepseekProfile } from '../web-product/live-limits.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, boundedRun, waitUntil } from '../web-product/service.mjs';
import {
  connectWithDeviceReceipt,
  isSessionSettled,
  launchBrowserOptions,
  readWorkspaceReviewDiff,
  registerWorkspace,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const liveFile = process.env.RSI_LIVE_ENV_FILE, model = process.env.RSI_LIVE_MODEL;
assert(Boolean(liveFile) === Boolean(model), 'live requires both explicit inputs');
let key;
const profile = liveFile ? deepseekProfile(model, liveLimits()) : undefined;
if (liveFile) key = await readDeepseekKey(liveFile);
const binary = paired.binary, assets = paired.assets;
assert(assets);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: true });

const results = [];
for (const [name, engine] of (liveFile ? [['chromium', chromium]] : [['chromium', chromium], ['firefox', firefox]])) {
  const report = join(output, name);
  await mkdir(report, { recursive: true });
  const service = await startService({
    binary,
    assets,
    report,
    deepseekKey: key,
    configure: async ({ config, workspace }) => {
      if (liveFile) {
        await writeFile(join(config, 'settings.json'), JSON.stringify({ 'rsi.agent': { default_model: { deployment: 'live', model }, default_reasoning_effort: 'off' } }));
        await writeFile(join(config, 'host-profiles/fixture/host.profile.toml'), profile);
      }
      const git = (...args) => boundedRun('/usr/bin/git', args, { cwd: workspace });
      git('init', '--quiet');
      await writeFile(join(workspace, 'card.txt'), 'committed\n');
      git('add', '.');
      git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'fixture');
      await writeFile(join(workspace, 'card.txt'), 'before\n');
    },
  });

  const browser = await engine.launch(launchBrowserOptions());
  let context, page;
  const errors = [];
  try {
    context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', e => errors.push(e.message));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} workspace review`));
    const workspace = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('select[aria-label="Workspace"]').selectOption(workspace.id);

    await page.locator('button[data-action="new-session"]').click();
    const activeItem = page.locator('.rsi-session-item.is-active');
    await activeItem.waitFor({ state: 'visible' });
    const sessionId = await activeItem.getAttribute('data-session-id');
    assert(sessionId);

    const promptText = liveFile
      ? 'This is a workspace review integration test. Use apply_patch exactly once to replace the only line before in card.txt with after · 界 followed by a newline. Do not use any other tool and do not create other files. Then reply REVIEW_LIVE_DONE.'
      : 'Please record an inline patch';
    await page.locator('textarea[name="prompt"]').fill(promptText);
    await page.locator('button[data-action="send-prompt"]').click();

    await waitUntil(
      async () =>
        (await readFile(join(service.workspace, 'card.txt'), 'utf8').catch(() => '')) === 'after · 界\n' &&
        (await isSessionSettled(page, sessionId)),
      'native patch settlement',
      liveFile ? 180_000 : 30_000,
    );

    const review = await readWorkspaceReviewDiff(page, workspace.workspaceKey, sessionId, 'card.txt');
    assert.match(review.diff?.text ?? '', /after · 界/);

    // Open the Diff Review dock in the mounted workbench UI and verify `.rsi-diff-hunk` renders `after · 界`!
    await page.locator('button[data-dock-tab="review"]').click();
    await waitUntil(async () => {
      const hunkText = await page.locator('.rsi-diff-hunk').first().textContent().catch(() => '');
      return hunkText.includes('after · 界');
    }, 'mounted Diff Review hunk rendering');

    await page.screenshot({ path: join(report, 'diff.png') });
    await page.setViewportSize({ width: 430, height: 900 });
    await page.screenshot({ path: join(report, 'diff-narrow.png') });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    assert.deepEqual(errors, []);
    results.push({
      browser: name,
      version: browser.version(),
      status: 'passed',
      model: model ?? null,
      mock_provider_requests: service.provider.requests.length,
      dirty_baseline: true,
      diff: review.diff?.text ?? '',
    });
  } catch (error) {
    if (page) await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    throw error;
  } finally {
    await context?.close().catch(() => {});
    await browser.close();
    await service.close();
  }
}

await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2));
console.log(JSON.stringify(results));
await closePaired();
