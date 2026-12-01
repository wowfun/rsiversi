import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright';
import { startService } from './service.mjs';
import { paired } from './paired-env.mjs';
import { connectWithDeviceReceipt, protocols, readCallerIdentity, rsiApi } from './workbench-browser.mjs';

const report = resolve(process.env.RSI_AUTOMATION_WEB_REPORT);
const seed = resolve(process.env.RSI_AUTOMATION_WEB_SEED);
await mkdir(report, { recursive: false });

let receipt;
const service = await startService({
  binary: paired.binary,
  assets: paired.assets,
  report,
  configure: async ({ config }) => {
    const runtime = JSON.parse(await readFile(join(seed, 'runtime-config.json'), 'utf8'));
    const host = join(config, 'host-profiles/fixture/host.profile.toml');
    await writeFile(
      host,
      `${await readFile(host, 'utf8')}\n[[steps]]\nkind="patch"\ntarget="automation"\nconfig_json=${JSON.stringify(JSON.stringify({ directory: seed, runtime }))}\n[[steps]]\nkind="patch"\ntarget="automation"\nenabled=true\n`,
    );
  },
});

try {
  receipt = service.register('Automation visual viewer');
} catch (error) {
  await service.close();
  throw error;
}

const browser = await chromium.launch({ headless: true });
try {
  const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));

  await connectWithDeviceReceipt(page, service.origin, receipt);
  const { deviceId } = await readCallerIdentity(page);
  assert(process.env.RSI_AUTOMATION_GRANT_PROBE, 'explicit Local Automation grant probe required');
  const policy = JSON.parse(service.probe(process.env.RSI_AUTOMATION_GRANT_PROBE, undefined, [deviceId]).stdout);
  assert(Number(policy.revision) > 0);

  const catalog = await rsiApi(page, protocols.automation, 'automation', 'catalog', 1, 'read', {});
  assert.equal(catalog.status, 200, JSON.stringify(catalog.body));

  for (const [name, width, height, theme] of [
    ['wide-light', 1440, 980, 'light'],
    ['narrow-light', 390, 844, 'light'],
    ['narrow-dark', 390, 844, 'dark'],
  ]) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme: theme });
    await page.screenshot({ path: join(report, `${name}.png`) });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'document horizontal overflow');
  }

  assert.deepEqual(errors, []);
  await writeFile(
    join(report, 'report.json'),
    JSON.stringify({ ok: true, deviceGrant: true, views: ['wide-light', 'narrow-light', 'narrow-dark'] }, null, 2),
  );
  await context.close();
} finally {
  await browser.close();
  await service.close();
}
