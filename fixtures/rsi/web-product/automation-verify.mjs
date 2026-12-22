import assert from 'node:assert/strict';
import { appendFile, readFile, writeFile, mkdir } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { chromium } from 'playwright';
import { cleanupAll } from './cleanup.mjs';
import { startService } from './service.mjs';
import { checkAttempts } from './automation-attempts.mjs';
import { closePaired, paired } from './paired-env.mjs';
import { connectWithDeviceReceipt, protocols, readCallerIdentity, openBrowserPage, rsiApi } from './workbench-browser.mjs';

const report = resolve(process.env.RSI_AUTOMATION_WEB_REPORT);
const seed = resolve(process.env.RSI_AUTOMATION_WEB_SEED);
await mkdir(report, { recursive: false });

const service = await startService({
  binary: paired.binary,
  assets: paired.assets,
  report,
  configure: async ({ config }) => {
    const runtime = JSON.parse(await readFile(join(seed, 'runtime-config.json'), 'utf8'));
    const host = join(config, 'host-profiles/fixture/host.profile.toml');
    await appendFile(
      host,
      `\n[[steps]]\nkind="patch"\ntarget="deploy-check"\nconfig_json=${JSON.stringify(JSON.stringify({ directory: seed, runtime }))}\n[[steps]]\nkind="patch"\ntarget="deploy-check"\nenabled=true\n`,
    );
  },
});

let browser;
try {
  const receipt = service.register('Automation viewer');
  const errors = [];
  let page;
  ({browser, page} = await openBrowserPage(chromium, errors));
  await connectWithDeviceReceipt(page, service.origin, receipt);
  const { deviceId, host_epoch } = await readCallerIdentity(page);
  const attempts = (target, granted) => target.evaluate(checkAttempts, {protocol:protocols.automation, epoch:host_epoch, granted});
  const before = await attempts(page, false);
  const probe = process.env.RSI_AUTOMATION_GRANT_PROBE;
  assert(probe, 'explicit Local Automation grant probe required');
  const policy = JSON.parse(service.probe(probe, undefined, [deviceId]).stdout);
  assert(Number(policy.revision) > 0);
  const after = await attempts(page, true);

  const other = await browser.newPage({ignoreHTTPSErrors:true});
  await connectWithDeviceReceipt(other, service.origin, service.register('Separate login'));
  assert.notEqual((await readCallerIdentity(other)).deviceId, deviceId);
  const hidden = await attempts(other, false);
  const denied = await rsiApi(other, protocols.automation, 'deploy-check', 'get', 1, 'read',
    {operation:'get', id:after.original});
  assert.equal(denied.status, 401);
  assert.deepEqual(errors, []);
  await writeFile(join(report, 'report.json'), JSON.stringify({
    ...before, ...after, other_visible:hidden.visible_before_grant, other_get_status:denied.status,
  }, null, 2));
} finally {
  await cleanupAll(() => browser?.close(), () => service.close(), closePaired);
}
