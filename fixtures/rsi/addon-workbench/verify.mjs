import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { createReadStream } from 'node:fs';
import { mkdir, readFile, writeFile, copyFile, chmod } from 'node:fs/promises';
import { resolve, join } from 'node:path';
import { startService, boundedRun, waitUntil } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, protocols, rsiApi, typertRpc } from '../web-product/dsh-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const report = resolve(process.env.RSI_WORKBENCH_REPORT ?? '.local/notes/0908/evidence/p8-workbench-browser');
const original = process.env.RSI_WORKBENCH_BINARY;
const assets = process.env.RSI_WEB_ASSETS;
assert.ok(original && assets, 'RSI_WORKBENCH_BINARY and RSI_WEB_ASSETS are required');
await mkdir(report, { recursive: true });
await writeFile(
  join(report, 'fixture-scripts.json'),
  JSON.stringify(
    await Promise.all(
      ['./verify.mjs', '../web-product/service.mjs'].map(async path => ({
        path,
        sha256: createHash('sha256').update(await readFile(new URL(path, import.meta.url))).digest('hex'),
      })),
    ),
    null,
    2,
  ),
);
const binary = join(report, process.platform === 'win32' ? 'workbench-addon.exe' : 'workbench-addon');
await copyFile(original, binary);
await chmod(binary, 0o700);
const binaryHash = createHash('sha256');
for await (const bytes of createReadStream(binary)) binaryHash.update(bytes);
const binarySha256 = binaryHash.digest('hex');
const profile = boundedRun(binary, ['fixture-profile']).stdout.toString();

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  const destination = join(report, name);
  await mkdir(destination, { recursive: true });
  const requests = [];
  const service = await startService({
    binary,
    assets,
    report: destination,
    embedded: true,
    registrationLabel: `${name} addon acceptance`,
    async configure({ config }) {
      const preset = join(config, 'agent-presets/workbench');
      await mkdir(preset, { recursive: true });
      await writeFile(join(preset, 'agent.profile.toml'), profile);
      const settingsPath = join(config, 'settings.json');
      const settings = JSON.parse(await readFile(settingsPath, 'utf8'));
      settings['rsi.agent-presets'] = { default: 'workbench' };
      await writeFile(settingsPath, JSON.stringify(settings));
    },
    onRequest(body) {
      requests.push({
        independentTool: body.tools?.some(tool => tool.function?.description === 'Independent workbench A') ?? false,
      });
    },
  });

  const browser = await engine.launch({ headless: true });
  const errors = [];
  let page;
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    await connectWithDeviceReceipt(page, service.origin, service.registration);

    const created = await typertRpc(page, 'session/create', { cwd: service.workspace });
    assert.equal(created.result?.ok, true, JSON.stringify(created));
    const sessionId = created.result.value.sessionId ?? created.result.value.id;

    await typertRpc(page, 'chat/prompt', { sessionId, prompt: 'Please record a typed addon result', attachments: [] });
    await waitUntil(() => requests.length >= 1, 'independent addon tool declaration');
    assert.equal(requests[0].independentTool, true, 'preset must include Independent workbench A');

    await waitUntil(async () => {
      const state = await typertRpc(page, 'session/state', { sessionId });
      return state.result?.ok && state.result.value?.running === false;
    }, 'typed addon turn settled');

    for (const [width, height, label] of [[1440, 900, 'typed-result'], [430, 900, 'typed-result-narrow']]) {
      await page.setViewportSize({ width, height });
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth > window.innerWidth + 1);
      assert.equal(overflow, false, `${label} overflow`);
      await page.screenshot({ path: join(destination, `${label}.png`) });
    }

    // Verify ungranted public browser settings write is denied at HTTP boundary.
    const denied = await rsiApi(page, protocols.settings, 'settings', 'replace', 1, 'mutation', {
      namespace: 'fixture.workbench',
      expected: null,
      value: { note: 'public browser settings' },
    });
    assert([401, 403, 422].includes(denied.status), JSON.stringify(denied));

    assert.deepEqual(errors, []);
    results.push({ browser: name, version: browser.version(), requests, passed: true });
  } catch (error) {
    if (page) {
      await page.screenshot({ path: join(destination, 'failure.png'), fullPage: true }).catch(() => {});
      await writeFile(join(destination, 'failure.html'), await page.content()).catch(() => {});
    }
    await writeFile(join(destination, 'failure.json'), JSON.stringify({ error: String(error), errors, requests }, null, 2));
    throw error;
  } finally {
    await browser.close();
    await service.close();
  }
}

await writeFile(join(report, 'result.json'), JSON.stringify({ binarySha256, results }, null, 2));
console.log(JSON.stringify({ binarySha256, results }));
