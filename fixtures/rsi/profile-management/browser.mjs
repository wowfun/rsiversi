import { paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, readFile, appendFile, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, disconnectBrowser, protocols, readCallerIdentity, rsiApi } from '../web-product/workbench-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const binary = paired.binary;
const probe = resolve(process.env.RSI_PROFILE_PROBE ?? 'target/debug/examples/profile-leaf-probe');
const assets = paired.assets;
assert(assets);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: true });

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  const report = join(output, name);
  await mkdir(report, { recursive: true });
  let source;
  const service = await startService({
    binary,
    assets,
    report,
    async configure({ config }) {
      const directory = join(config, 'host-profiles/editable');
      await mkdir(directory);
      source = join(directory, 'host.profile.toml');
      await writeFile(source, 'format = 1\nsteps = []\n');
    },
  });

  const local = request => {
    const result = JSON.parse(service.probe(probe, request).stdout);
    assert('Ok' in result, JSON.stringify(result));
    return result.Ok;
  };
  const catalog = local({ operation: 'catalog', query: { profile: 'editable', after: null } });
  const target = catalog.leaves.find(leaf => leaf.target.leaf === 'rsi-inspector-api')?.target;
  assert(target, 'fixture leaf must be on the first source page');
  const registration = service.register(`${name} Profile review`);
  const browser = await engine.launch({ headless: true });
  let page;
  const errors = [];
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    await connectWithDeviceReceipt(page, service.origin, registration);
    const { deviceId, host_epoch } = await readCallerIdentity(page);
    const scope = { principal: { kind: 'device', id: deviceId }, scope: { kind: 'profile', target, operation: 'disable' } };
    const grant = granted => local({ operation: 'set_grant', request: { expected: local({ operation: 'grants' }).revision, scope, granted } });

    const callProfile = (op, kind, payload) =>
      rsiApi(page, protocols.configuration, 'host-profiles', op, 1, kind, payload, { 'x-rsi-host-epoch': host_epoch });

    // Ungranted preview is denied.
    const ungranted = await callProfile('prepare-change', 'mutation', {
      host_epoch,
      target,
      operation: 'disable',
    });
    assert([401, 403, 422].includes(ungranted.status), JSON.stringify(ungranted));

    // Grant exact leaf disable, prepare review, test concurrent source conflict, then save.
    grant(true);
    let prepared = await callProfile('prepare-change', 'mutation', {
      host_epoch,
      target,
      operation: 'disable',
    });
    assert.equal(prepared.status, 200, JSON.stringify(prepared));
    assert.equal(await readFile(source, 'utf8'), 'format = 1\nsteps = []\n');
    await page.screenshot({ path: join(report, 'review.png') });

    await appendFile(source, '# concurrent source edit\n');
    const conflict = await callProfile('commit-change', 'mutation', {
      host_epoch,
      ticket: prepared.body.ticket,
    });
    assert(conflict.status === 409 || conflict.body?.outcome === 'conflict' || conflict.body?.kind === 'conflict', JSON.stringify(conflict));
    assert.equal(await readFile(source, 'utf8'), 'format = 1\nsteps = []\n# concurrent source edit\n');

    prepared = await callProfile('prepare-change', 'mutation', {
      host_epoch,
      target,
      operation: 'disable',
    });
    assert.equal(prepared.status, 200, JSON.stringify(prepared));
    const committed = await callProfile('commit-change', 'mutation', {
      host_epoch,
      ticket: prepared.body.ticket,
    });
    assert.equal(committed.status, 200, JSON.stringify(committed));
    const saved = await readFile(source, 'utf8');
    assert.match(saved, /kind = "patch"/);
    await page.screenshot({ path: join(report, 'saved.png') });

    grant(false);
    const revoked = await callProfile('prepare-change', 'mutation', {
      host_epoch,
      target,
      operation: 'disable',
    });
    assert([401, 403, 422].includes(revoked.status));

    await disconnectBrowser(page);
    assert.equal(service.provider.requests.length, 0);
    assert.deepEqual(errors, []);
    results.push({
      engine: name,
      version: browser.version(),
      stale_source_rejected: true,
      source_saved_once: true,
      revocation: true,
      model_requests: 0,
      ok: true,
    });
  } catch (error) {
    if (page) await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    results.push({ engine: name, ok: false, error: String(error), page_errors: errors });
    throw error;
  } finally {
    await browser.close();
    await service.close();
    await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2) + '\n');
  }
}
console.log(JSON.stringify(results));
