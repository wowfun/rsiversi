import { paired } from '../web-product/paired-env.mjs';
import { liveLimits, readDeepseekKey, deepseekProfile } from '../web-product/live-limits.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, writeFile, readFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, boundedRun, waitUntil } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, typertRpc } from '../web-product/dsh-browser.mjs';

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

  const browser = await engine.launch({ headless: true });
  let page;
  const errors = [];
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', e => errors.push(e.message));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} workspace review`));
    const created = await typertRpc(page, 'session/create', { cwd: service.workspace });
    assert.equal(created.result?.ok, true, JSON.stringify(created));
    const sessionId = created.result.value.sessionId ?? created.result.value.id;

    const promptText = liveFile
      ? 'This is a workspace review integration test. Use apply_patch exactly once to replace the only line before in card.txt with after · 界 followed by a newline. Do not use any other tool and do not create other files. Then reply REVIEW_LIVE_DONE.'
      : 'Please record an inline patch';
    await typertRpc(page, 'chat/prompt', { sessionId, prompt: promptText, attachments: [] });

    await waitUntil(
      async () => (await readFile(join(service.workspace, 'card.txt'), 'utf8').catch(() => '')) === 'after · 界\n',
      'native patch settlement',
      liveFile ? 180_000 : 30_000,
    );

    const changes = await page.evaluate(async id => {
      const summary = await fetch(`/api/changes.summary?sessionId=${encodeURIComponent(id)}`, { credentials: 'same-origin' });
      const diff = await fetch(`/api/changes.diff?sessionId=${encodeURIComponent(id)}&path=card.txt`, { credentials: 'same-origin' });
      return {
        summaryStatus: summary.status,
        summaryJson: await summary.json(),
        diffStatus: diff.status,
        diffText: await diff.text(),
      };
    }, sessionId);

    assert.equal(changes.summaryStatus, 200);
    assert.equal(changes.diffStatus, 200);
    assert.match(changes.diffText, /after · 界/);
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
      diff: changes.diffText,
    });
  } catch (error) {
    if (page) await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    throw error;
  } finally {
    await browser.close();
    await service.close();
  }
}

await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2));
console.log(JSON.stringify(results));
