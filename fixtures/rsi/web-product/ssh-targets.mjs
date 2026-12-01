import { paired } from './paired-env.mjs';
import { verifyTargetIsolation } from './ssh-contention.mjs';
import { assemble } from '../../../apps/devtools/packages.mjs';
import { wireDescriptor } from '../../../apps/devtools/wire-descriptors.mjs';
import { startService, waitUntil, boundedRun } from './service.mjs';
import { connectWithDeviceReceipt, readCallerIdentity } from './workbench-browser.mjs';
import { chromium, request as requests } from 'playwright';
import { mkdir, mkdtemp, readFile, writeFile, rm } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { tmpdir } from 'node:os';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import net from 'node:net';
import assert from 'node:assert/strict';

const report = process.env.RSI_REPORT_DIR;
assert(report);
await mkdir(report, { recursive: true });
const configurationProtocol = wireDescriptor(new URL('../../../crates/rsi/configuration-api/wire-contract.json', import.meta.url));
const pickerProtocol = wireDescriptor(new URL('../../../crates/rsi/directory-picker-api/wire-contract.json', import.meta.url));
const required = name => { assert(process.env[name], `explicit ${name} required`); return process.env[name]; };
const sshdBinary = required('RSI_TEST_SSHD');
const sessionBinary = process.env.RSI_TEST_SSH_SESSION;
const authBinary = process.env.RSI_TEST_SSH_AUTH;
const user = required('RSI_TEST_SSH_USER');
const fixtures = required('RSI_TEST_SSH_FIXTURES');
const root = await mkdtemp(join(tmpdir(), 'rsi-product-ssh-'));
const authorized = await mkdtemp(join(fixtures, 'product-'));
let service, browser, sshd, page, deviceApi;
const checks = [], errors = [], screens = [];
const probe = resolve(process.env.RSI_PROFILE_PROBE ?? 'target/debug/examples/profile-leaf-probe');

try {
  const hostKey = join(root, 'host'), identity = join(root, 'identity');
  for (const key of [hostKey, identity]) boundedRun('/usr/bin/ssh-keygen', ['-q', '-t', 'ed25519', '-N', '', '-f', key]);
  await writeFile(join(authorized, 'authorized_keys'), await readFile(`${identity}.pub`), { mode: 0o600 });
  const listener = net.createServer();
  await new Promise(resolve => listener.listen(0, '127.0.0.1', resolve));
  const port = listener.address().port;
  await new Promise(resolve => listener.close(resolve));
  const config = join(root, 'sshd_config');
  await writeFile(
    config,
    `Port ${port}\nListenAddress 127.0.0.1\nHostKey ${hostKey}\nPidFile ${root}/sshd.pid\nAuthorizedKeysFile ${authorized}/authorized_keys\n${sessionBinary ? `SshdSessionPath ${sessionBinary}\n` : ''}${authBinary ? `SshdAuthPath ${authBinary}\n` : ''}PasswordAuthentication no\nKbdInteractiveAuthentication no\nAuthenticationMethods publickey\nUsePAM no\nStrictModes yes\nAllowUsers ${user}\nAllowTcpForwarding no\nAllowAgentForwarding no\nX11Forwarding no\nPermitTunnel no\nPermitUserEnvironment no\n`,
  );
  const sshEnv = process.env.RSI_TEST_SSH_LIBRARY_PATH ? { LD_LIBRARY_PATH: process.env.RSI_TEST_SSH_LIBRARY_PATH } : {};
  sshd = spawn(sshdBinary, ['-D', '-e', '-f', config], { env: sshEnv, stdio: ['ignore', 'ignore', 'pipe'] });
  let log = '';
  sshd.stderr.on('data', bytes => { if (log.length < 65536) log += bytes.toString(); });
  await waitUntil(async () => {
    assert.equal(sshd.exitCode, null, log);
    return await new Promise(resolve => {
      const socket = net.connect(port, '127.0.0.1');
      socket.once('connect', () => { socket.destroy(); resolve(true); });
      socket.once('error', () => resolve(false));
    });
  }, 'isolated sshd');

  service = await startService({ binary: paired.binary, assets: paired.assets, report });
  const helperPackage = join(root, 'helper-package');
  await assemble('ssh-helper', helperPackage, required('RSI_TEST_HELPER_BIN'));
  service.run(['plugin', 'install', '--local', helperPackage]);
  const local = request => {
    const result = JSON.parse(service.probe(probe, request).stdout);
    assert('Ok' in result, JSON.stringify(result));
    return result.Ok;
  };

  browser = await chromium.launch({ headless: true });
  const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
  page = await context.newPage();
  page.setDefaultTimeout(60_000);
  page.on('pageerror', error => errors.push(error.message));
  const registration = service.register('SSH target product verification');
  deviceApi = await requests.newContext({
    ignoreHTTPSErrors: true,
    extraHTTPHeaders: { authorization: `Bearer ${registration.token}`, 'x-rsi-wire-version': '2' },
  });

  await connectWithDeviceReceipt(page, service.origin, registration);
  const { deviceId: domainOwner } = await readCallerIdentity(page);

  let catalog = local({ operation: 'ssh_catalog' });
  const remote = (operation, input) =>
    deviceApi.post(
      `${service.origin}/api/v2/${configurationProtocol.name}/${configurationProtocol.version}/ssh-targets/${operation}/1/${['catalog', 'resolve-directory'].includes(operation) ? 'read' : 'mutation'}`,
      { headers: { 'x-rsi-host-epoch': catalog.host_epoch }, data: input },
    );
  const candidateId = 'a'.repeat(32);
  const submitted = await remote('put-candidate', {
    host_epoch: catalog.host_epoch,
    expected: '0',
    candidate: { target: candidateId, name: 'Isolated Linux SSH', endpoint: { host: '127.0.0.1', port, user } },
  });
  assert.equal(submitted.status(), 200);
  catalog = local({ operation: 'ssh_catalog' });
  let target = catalog.targets[0];

  const picker = (operation, request) =>
    deviceApi.post(
      `${service.origin}/api/v2/${pickerProtocol.name}/${pickerProtocol.version}/directory-picker/${operation}/2/${operation === 'create' ? 'mutation' : 'read'}`,
      { headers: { 'x-rsi-host-epoch': catalog.host_epoch }, data: { location: { kind: 'ssh', target: target.candidate.target }, request } },
    );

  assert([401, 403].includes((await picker('list', { path: service.workspace })).status()));
  assert([401, 403].includes((await picker('create', { parent: service.workspace, name: 'ungranted' })).status()));
  checks.push('remote picker listing and creation denied before Use');

  const publicKey = (await readFile(`${hostKey}.pub`, 'utf8')).trim().split(/\s+/);
  const fingerprint = `SHA256:${createHash('sha256').update(Buffer.from(publicKey[1], 'base64')).digest('base64').replace(/=+$/, '')}`;
  target = local({
    operation: 'ssh_trust',
    request: {
      selection: { host_epoch: catalog.host_epoch, target: target.candidate.target, revision: target.revision },
      host_key: { algorithm: publicKey[0], base64: publicKey[1] },
      fingerprint,
      identity_path: identity,
    },
  });

  const grant = granted => {
    for (const id of new Set([registration.id, domainOwner].filter(Boolean))) {
      local({
        operation: 'set_grant',
        request: { expected: local({ operation: 'grants' }).revision, scope: { principal: { kind: 'device', id }, scope: { kind: 'ssh_use', target: target.candidate.target } }, granted },
      });
    }
  };
  grant(true);

  const connectedResp = await remote('connect', {
    selection: { host_epoch: catalog.host_epoch, target: target.candidate.target, revision: target.revision },
    expected_connection_epoch: null,
  });
  assert.equal(connectedResp.status(), 200);
  catalog = local({ operation: 'ssh_catalog' });
  target = catalog.targets[0];
  assert(target.connected);
  const oldEpoch = target.connection_epoch;
  checks.push('real generated SSH config and receipt-verified musl helper connected');

  const pickerStatus = await picker('status', null);
  assert.equal(pickerStatus.status(), 200);
  assert.deepEqual(await pickerStatus.json(), { supported: true, allowed: true });

  const reconnected = await remote('connect', {
    selection: { host_epoch: catalog.host_epoch, target: target.candidate.target, revision: target.revision },
    expected_connection_epoch: oldEpoch,
  });
  assert.equal(reconnected.status(), 200);
  const currentTarget = local({ operation: 'ssh_catalog' }).targets[0];
  assert.notEqual(currentTarget.connection_epoch, oldEpoch);

  const currentRequest = {
    connection: {
      selection: { host_epoch: catalog.host_epoch, target: currentTarget.candidate.target, revision: currentTarget.revision },
      expected_connection_epoch: currentTarget.connection_epoch,
    },
    path: service.workspace,
  };
  assert.equal((await remote('resolve-directory', currentRequest)).status(), 200);

  grant(false);
  assert([401, 403].includes((await remote('resolve-directory', currentRequest)).status()));
  checks.push('same live HTTP directory request denied immediately after Use revocation');

  for (const [width, height] of [[1440, 900], [390, 844]]) {
    await page.setViewportSize({ width, height });
    const file = `ssh-${width}.png`;
    await page.screenshot({ path: join(report, file) });
    screens.push({ width, height, file });
  }

  checks.push(
    await verifyTargetIsolation({
      remote,
      local,
      epoch: catalog.host_epoch,
      device: registration.id,
      endpoint: target.candidate.endpoint,
      hostKey: { algorithm: publicKey[0], base64: publicKey[1] },
      fingerprint,
      identity,
      currentRequest,
    }),
  );

  assert.deepEqual(errors, []);
  await writeFile(
    join(report, 'result.json'),
    JSON.stringify({ family: paired.receipt.family_sha256, browser: browser.version(), checks, screens, errors }, null, 2),
  );
} catch (error) {
  if (page) {
    await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    await writeFile(join(report, 'failure.txt'), String(error));
  }
  throw error;
} finally {
  if (deviceApi) await deviceApi.dispose();
  if (browser) await browser.close();
  if (service) await service.close();
  if (sshd && sshd.exitCode === null) {
    sshd.kill('SIGKILL');
    await new Promise(resolve => sshd.once('exit', resolve));
  }
  await rm(root, { recursive: true, force: true });
  await rm(authorized, { recursive: true, force: true });
}
