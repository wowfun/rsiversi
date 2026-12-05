import { closePaired, paired } from '../web-product/paired-env.mjs';
import { liveLimits, readDeepseekKey, deepseekProfile } from '../web-product/live-limits.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, boundedRun } from '../web-product/service.mjs';
import {
  chooseConversationAction,
  connectWithDeviceReceipt,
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
    networkProxy: liveFile ? process.env.RSI_LIVE_PROXY : undefined,
    configure: async ({ config, workspace }) => {
      if (liveFile) {
        await writeFile(join(config, 'settings.json'), JSON.stringify({ 'rsi.agent': { default_model: { deployment: 'live', model }, default_reasoning_effort: 'off' } }));
        await writeFile(join(config, 'host-profiles/fixture/host.profile.toml'), profile);
      }
      const git = (...args) => boundedRun('git', args, {
        cwd: workspace,
        env: { ...process.env, GIT_CONFIG_NOSYSTEM: '1', GIT_CONFIG_GLOBAL: join(config, 'fixture.gitconfig') },
      });
      git('init', '--quiet');
      await writeFile(join(workspace, 'card.txt'), 'committed\n');
      git('add', '.');
      git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', 'commit', '-qm', 'fixture');
      await writeFile(join(workspace, 'card.txt'), 'before\n');
    },
  });

  let browser, context, page;
  const errors = [];
  try {
    browser = await engine.launch(engine === chromium ? launchBrowserOptions() : { headless: true });
    context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', e => errors.push(e.message));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} workspace review`));
    const workspace = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);

    const windows = process.platform === 'win32';
    const tool = windows ? 'pwsh' : 'apply_patch';
    const promptText = liveFile
      ? `In this temporary workspace, use ${tool} once to edit only card.txt. Write exactly the text between the backticks: \`after · 界\`. Keep both spaces and the middle dot (U+00B7). End the file with one LF, UTF-8 without BOM. Then reply REVIEW_LIVE_DONE.`
      : windows ? 'Please record a PowerShell file edit' : 'Please record an inline patch';
    await page.locator('textarea[name="prompt"]').fill(promptText);
    await page.locator('button[data-action="send-prompt"]').click();

    if (liveFile) {
      await page.locator('.rsi-entry-assistant').filter({hasText: 'REVIEW_LIVE_DONE'}).first().waitFor({timeout: 180_000});
    } else {
      await page.locator('[data-action="fork-turn"]').first().waitFor();
    }
    await page.locator('[data-action="stop-turn"]').waitFor({state: 'hidden', timeout: liveFile ? 180_000 : 30_000});
    const sessionId = await page.locator('[data-session-id][aria-current="page"]').getAttribute('data-session-id');
    assert(sessionId);
    assert.equal(await readFile(join(service.workspace, 'card.txt'), 'utf8'), 'after · 界\n');
    const modelRequests = service.provider.requests.length;
    if (liveFile) assert.equal(modelRequests, 0);
    else assert(modelRequests > 0);

    const review = await readWorkspaceReviewDiff(page, workspace.workspaceKey, sessionId, 'card.txt');
    assert.match(review.diff?.text ?? '', /after · 界/);

    await chooseConversationAction(page, 'button[data-dock-tab="review"]');
    await page.locator('.rsi-diff-add').filter({hasText: 'after · 界'}).waitFor();
    assert.equal(service.provider.requests.length, modelRequests);

    await page.screenshot({ path: join(report, 'diff.png') });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.locator('#rsi-inspector').waitFor({state:'hidden'});
    await page.locator('[data-action="conversation-actions"]').click();
    await page.locator('button[data-dock-tab="review"]').click();
    await page.locator('.rsi-diff-add').filter({hasText:'after · 界'}).waitFor();
    await page.screenshot({ path: join(report, 'diff-narrow.png') });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
    assert.deepEqual(errors, []);
    results.push({
      browser: name,
      version: browser.version(),
      status: 'passed',
      model: model ?? null,
      tool,
      mock_provider_requests: service.provider.requests.length,
      dirty_baseline: true,
      session: sessionId,
      interval: review.summary.id,
      diff: review.diff?.text ?? '',
    });
  } catch (error) {
    if (page) await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    throw error;
  } finally {
    await context?.close().catch(() => {});
    await browser?.close();
    await service.close();
  }
}

await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2));
console.log(JSON.stringify(results));
await closePaired();
