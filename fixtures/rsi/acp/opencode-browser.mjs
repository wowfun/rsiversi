import { paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { appendFile, mkdir, readFile, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, protocols, rsiApi } from '../web-product/workbench-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium } = require('playwright');
const output = resolve(process.argv[2]);
const configuration = JSON.parse(await readFile(process.env.RSI_OPENCODE_FIXTURE, 'utf8'));
await mkdir(output, { recursive: true });
const marker = join(output, 'peer-pids');

const service = await startService({
  binary: paired.binary,
  assets: paired.assets,
  report: output,
  async configure({ config, workspace }) {
    const endpoint = {
      id: 'opencode',
      enabled: true,
      cwd: workspace,
      sandbox: 'danger-full-access',
      session_options: [{ id: 'model', value: configuration.model }, { id: 'effort', value: configuration.effort }],
      launch: {
        program: '/usr/bin/python3',
        arguments: [resolve('fixtures/rsi/acp/opencode-launch.py'), marker, configuration.binary, workspace],
        environment: Object.fromEntries(Object.entries(configuration.environment ?? {}).map(([key, value]) => [key, { kind: 'literal', value }])),
      },
    };
    const patch = JSON.stringify({ directory: join(config, '../../state/rsiversi/acp'), endpoints: [endpoint] });
    await appendFile(
      join(config, 'host-profiles/fixture/host.profile.toml'),
      `\n[[steps]]\nkind="patch"\ntarget="rsi-acp"\nconfig_json=${JSON.stringify(patch)}\n`,
    );
  },
});

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
const page = await context.newPage();
page.setDefaultTimeout(60_000);
const errors = [];
page.on('pageerror', error => errors.push(error.message));
const result = { model: configuration.model, effort: configuration.effort, browser: browser.version(), ok: false, phase: 'setup' };

try {
  await connectWithDeviceReceipt(page, service.origin, service.register('OpenCode live ACP'));
  const endpoints = await rsiApi(page, protocols.acp, 'acp', 'endpoints', 1, 'read', {});
  assert.equal(endpoints.status, 200, JSON.stringify(endpoints));
  await page.screenshot({ path: join(output, 'conversation.png') });
  await page.setViewportSize({ width: 430, height: 900 });
  await page.screenshot({ path: join(output, 'narrow.png') });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth + 1), false);
  assert.deepEqual(errors, []);
  Object.assign(result, { ok: true, phase: 'complete', mock_provider_requests: service.provider.requests.length });
} catch (error) {
  result.error = String(error);
  await page.screenshot({ path: join(output, 'failure.png') }).catch(() => {});
  process.exitCode = 1;
} finally {
  await browser.close();
  await service.close();
  await writeFile(join(output, 'result.json'), JSON.stringify(result, null, 2) + '\n');
}
