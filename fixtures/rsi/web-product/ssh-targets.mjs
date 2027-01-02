import { closePaired, paired } from './paired-env.mjs';
import { cleanupAll } from './cleanup.mjs';
import { png } from './png.mjs';
import { observeJsonStream } from './model-stream-probe.mjs';
import { verifyTargetIsolation } from './ssh-contention.mjs';
import { assemble } from '../../../apps/devtools/packages.mjs';
import { startService, waitUntil, boundedRun } from './service.mjs';
import { chooseConversationAction, connectWithDeviceReceipt, isSessionSettled, launchBrowserOptions, pickWorkspaceDirectory,
  protocols, readCallerIdentity, rsiApi, submitSessionPrompt, writeBrowserResult } from './workbench-browser.mjs';
import { chromium, request as requests } from 'playwright';
import { mkdir, mkdtemp, readFile, writeFile, rm, symlink } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { tmpdir, userInfo } from 'node:os';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import net from 'node:net';
import assert from 'node:assert/strict';

const report = process.env.RSI_REPORT_DIR;
assert(report);
await mkdir(report, { recursive: true });
const { configuration: configurationProtocol, picker: pickerProtocol } = protocols;
const required = name => { assert(process.env[name], `explicit ${name} required`); return process.env[name]; };
const sshdBinary = required('RSI_TEST_SSHD');
const sessionBinary = process.env.RSI_TEST_SSH_SESSION;
const authBinary = process.env.RSI_TEST_SSH_AUTH;
const user = required('RSI_TEST_SSH_USER');
const fixtures = required('RSI_TEST_SSH_FIXTURES');
const root = await mkdtemp(join(tmpdir(), 'rsi-product-ssh-'));
const authorized = await mkdtemp(join(fixtures, 'product-'));
let service, browser, sshd, page, deviceApi, helperCache;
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

  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
  page = await context.newPage();
  page.setDefaultTimeout(60_000);
  page.on('pageerror', error => errors.push(error.message));
  const registration = service.register('SSH target product verification');
  deviceApi = await requests.newContext({
    ignoreHTTPSErrors: true,
    extraHTTPHeaders: { authorization: `Bearer ${registration.token}`, 'x-rsi-wire-version': '2' },
  });

  const previews = [];
  let recent;
  page.on('websocket', socket => {
    const observer = observeJsonStream(path => path.endsWith('/navigation/observe/2/stream'), body => {
      recent = JSON.parse(body).page.entries;
    });
    socket.on('framesent', observer.sent);
    socket.on('framereceived', observer.received);
  });
  page.on('websocket', socket => socket.on('framesent', ({payload}) => {
    if (typeof payload === 'string' && payload.startsWith('01:') && payload.includes('/files/read-lines/1/read\n')) {
      previews.push(JSON.parse(payload.slice(payload.indexOf('\n') + 1)));
    }
  }));
  await connectWithDeviceReceipt(page, service.origin, registration);
  if (user === userInfo().username) {
    const { body } = await rsiApi(page, protocols.api, 'connection', 'describe', 1, 'read', { wire_version: 2 });
    assert.match(body.endpoint_id, /^[0-9a-f]{32}$/);
    helperCache = join('/run/user', String(process.getuid()), 'rsi-ssh', body.endpoint_id);
  }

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

  const grant = granted => local({
    operation: 'set_grant',
    request: {
      expected: local({ operation: 'grants' }).revision,
      scope: { principal: { kind: 'device', id: registration.id }, scope: { kind: 'ssh_use', target: candidateId } },
      granted,
    },
  });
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

  const name = 'Remote notes.txt';
  const text = 'Remote workspace · 目录';
  await writeFile(join(service.workspace, name), text);
  await page.locator('[data-action="add-workspace"]').click();
  const dialog = page.locator('dialog.rsi-workspace-picker');
  await dialog.locator('.rsi-dir-location-select').selectOption('ssh');
  const targetPicker = dialog.locator('[name="sshTarget"]');
  await targetPicker.selectOption(candidateId);
  assert.equal(await targetPicker.locator('option:checked').textContent(), 'Isolated Linux SSH');
  assert.equal(await targetPicker.getAttribute('title'), `${user}@127.0.0.1:${port}`);
  await pickWorkspaceDirectory(dialog, service.workspace);
  await page.locator('[data-action="new-session"]').click();
  await page.locator('[data-session-id][aria-current="page"]').waitFor();
  const selected = page.locator('[data-action="select-workspace"][aria-current]');
  assert.match(await selected.textContent(), /Isolated Linux SSH/);
  assert((await selected.getAttribute('aria-description')).includes(candidateId));
  assert.match(await page.locator('.rsi-session-folder-parent:visible').first().textContent(), /Isolated Linux SSH/);
  await page.screenshot({ path: join(report, 'ssh-sidebar.png') });
  screens.push({ width: 1440, height: 900, file: 'ssh-sidebar.png' });
  await chooseConversationAction(page, '[data-dock-tab="files"]');
  const files = page.locator('#rsi-file-navigator');
  await files.getByRole('button', { name: 'File actions: ' + name, exact: true }).click();
  const [download] = await Promise.all([
    page.waitForEvent('download'),
    page.locator('[data-menu-action="download"]').click(),
  ]);
  assert.equal(download.suggestedFilename(), name);
  assert.equal(await readFile(await download.path(), 'utf8'), text);
  const fileUrl = new URL(download.url());
  assert.equal(fileUrl.searchParams.get('device'), registration.id);
  const { target: sessionId, input } = JSON.parse(fileUrl.searchParams.get('file'));
  assert.deepEqual(input, { path: Buffer.from(name).toString('hex'), location: { kind: 'ssh', target: candidateId } });
  await download.delete();
  await files.getByRole('button', { name, exact: true }).click();
  await page.locator('.rsi-file-viewer pre').getByText(text, { exact: true }).waitFor();
  assert.deepEqual(previews, [{ target: sessionId, input }]);
  checks.push('remote directory selected in the picker, matching SSH preview and download');

  for (const [width, height] of [[1440, 900], [390, 844]]) {
    await page.setViewportSize({ width, height });
    const file = `ssh-${width}.png`;
    await page.screenshot({ path: join(report, file) });
    screens.push({ width, height, file });
  }

  const workspaces = async client => {
    const { status, body } = await rsiApi(client, protocols.workspace, 'workspace', 'list', 7, 'read', { after: null, limit: 256 });
    assert.equal(status, 200);
    return body.records;
  };
  const visible = await workspaces(page);
  const {id: localId, coordinates: localFolder} = visible.find(row => row.coordinates.location.kind === 'local');
  const remoteId = visible.find(row => row.coordinates.location.target === candidateId).id;
  const secondary = join(root, 'secondary');
  const alias = join(root, 'second-link');
  await mkdir(secondary);
  await symlink(secondary, alias, 'dir');
  const folders = [service.workspace, secondary];
  const checked = await rsiApi(page, protocols.workspace, 'workspace', 'check-folders', 7, 'read', {
    id: remoteId, folders: [...folders, join(service.workspace, name), join(root, 'missing'), alias],
  });
  assert.equal(checked.status, 200);
  assert.deepEqual(checked.body, {statuses:['ok', 'ok', 'missing_directory', 'missing_directory', 'ok'], inside_installation_directory:[]});
  const updated = await rsiApi(page, protocols.workspace, 'workspace', 'update', 7, 'mutation', { id: remoteId, folders });
  assert.equal(updated.status, 200);
  assert.deepEqual((await workspaces(page)).find(row => row.id === remoteId).extra_paths, [secondary]);
  checks.push('checked remote folders in order and added an extra directory');

  const assertDenied = async client => {
    const access = await workspaces(client);
    assert(access.some(row => row.id === localId), 'local workspaces stay visible');
    assert(!access.some(row => row.id === remoteId), 'ungranted remote workspace hidden');
    const body = await rsiApi(client, protocols.files, 'files', 'read-lines', 1, 'read', { target: sessionId, input });
    assert([401, 403].includes(body.status), 'remote preview must require Use, received ' + body.status);
    const request = new URL(fileUrl);
    const { deviceId } = await readCallerIdentity(client);
    request.searchParams.set('device', deviceId);
    const status = await client.evaluate(async url => (await fetch(url)).status, request.href);
    assert([401, 403].includes(status), 'remote download must require Use, received ' + status);
    return deviceId;
  };

  const peer = await browser.newPage({ ignoreHTTPSErrors: true });
  peer.on('pageerror', error => errors.push(error.message));
  await connectWithDeviceReceipt(peer, service.origin, service.register('SSH peer without Use', { configuration: false }));
  assert.notEqual(await assertDenied(peer), registration.id);
  await peer.close();
  checks.push('paired browser sees the same local workspace and cannot read the remote workspace or its files');

  await page.setViewportSize({width:1440, height:900});
  const heading = id => page.locator(`[data-action="toggle-workspace"][data-workspace-id="${id}"]`);
  const remoteVisible = () => recent?.some(row => row.session === sessionId);
  await heading(remoteId).waitFor();
  const composer = page.locator('[data-composer-input]').first();
  const draft = 'Keep this edit with the authorized conversation';
  const row = page.locator(`#rsi-navigation [data-session-id="${sessionId}"]`);
  const search = page.locator('[data-action="search-history"]');
  const result = page.locator(`search.rsi-history-search [data-session-id="${sessionId}"]`);
  const newSession = async id => {
    await heading(id).hover();
    await page.locator(`[data-action="new-workspace-session"][data-workspace-id="${id}"]`).click();
    await page.locator(`[data-action="select-workspace"][aria-current="true"][data-workspace-id="${id}"]`).waitFor();
  };
  await composer.fill(draft);
  await newSession(localId);
  await row.waitFor({state:'detached'});
  await search.click();
  await result.waitFor();
  grant(false);
  await heading(remoteId).waitFor({state:'detached'});
  await result.waitFor({state:'detached'});
  await page.locator('[data-action="close-search"]').click();
  grant(true);
  await heading(remoteId).waitFor();
  assert.equal(await composer.evaluate(el => el.value), '');
  await newSession(remoteId);
  await page.waitForFunction(expected => document.querySelector('[data-composer-input]')?.value === expected, draft);
  checks.push('an inactive private SSH draft leaves Search on withdrawal and resumes only on authorized return');

  // Enroll the draft without starting a model turn.
  const markdown = '![plot](./out.png)';
  await submitSessionPrompt(page, sessionId, 'Remote plot\n\n' + markdown, 'next_step');
  await waitUntil(remoteVisible, 'initial remote Session');
  await row.waitFor();
  grant(false);
  await heading(remoteId).waitFor({state:'detached'});
  await waitUntil(() => !remoteVisible(), 'remote Session disappeared');
  await row.waitFor({state:'detached'});
  await page.locator('.rsi-file-viewer pre').waitFor({state:'hidden'});
  assert.equal(await composer.evaluate(el => el.value), '');
  await heading(localId).waitFor();
  assert.equal(await assertDenied(page), registration.id);
  assert([401, 403].includes((await remote('resolve-directory', currentRequest)).status()));
  checks.push('same live HTTP directory request denied immediately after Use revocation');
  const reopenRemote = async () => {
    grant(true);
    await heading(remoteId).waitFor();
    await waitUntil(remoteVisible, 'restored remote Session');
    assert.equal(await composer.evaluate(el => el.value), '');
    await search.click();
    await result.click();
    await page.waitForFunction(expected => document.querySelector('[data-composer-input]')?.value === expected, draft);
  };
  await reopenRemote();
  await page.locator('.rsi-file-viewer pre').getByText(text, { exact: true }).waitFor();
  await search.click();
  await result.waitFor();
  grant(false);
  await waitUntil(() => !remoteVisible(), 'restored Session removed again');
  await result.waitFor({state:'detached'});
  await page.locator('[data-action="close-search"]').click();
  await heading(remoteId).waitFor({state:'detached'});
  checks.push('revocation closes the selected Session, preview and search result while keeping its draft for explicit return');
  await heading(localId).waitFor();
  checks.push('live SSH registration and Session removed and restored on grant changes without a reload');

  const main = page.locator('#rsi-conversation-transcript');
  const plotSize = async pane => {
    const plot = pane.locator('img[alt="plot"]');
    await plot.waitFor();
    return plot.evaluate(async image => {
      await image.decode();
      return [image.naturalWidth, image.naturalHeight];
    });
  };
  const send = page.locator('[data-action="send-prompt"]');
  await writeFile(join(service.workspace, 'out.png'), png(96, 64, [212,106,55,255]));
  await writeFile(join(localFolder.path, 'out.png'), png(128, 80, [50,123,219,255]));
  await reopenRemote();
  await send.click();
  assert.deepEqual(await plotSize(main), [96,64]);
  await waitUntil(() => isSessionSettled(page, sessionId), 'remote plot completion');
  await newSession(localId);
  await composer.fill('Local plot\n\n' + markdown);
  await send.click();
  assert.deepEqual(await plotSize(main), [128,80]);
  const dock = page.locator('#rsi-inspector');
  if (!await dock.isVisible()) await page.locator('[data-action="open-inspector"]').click();
  await row.dragTo(dock, {targetPosition:{x:80,y:230}});
  const side = page.locator(`[data-sidebar-chat="${sessionId}"]`);
  assert.deepEqual(await plotSize(side), [96,64]);
  assert.deepEqual(await plotSize(main), [128,80]);
  await page.screenshot({path:join(report, 'ssh-plots.png')});
  screens.push({width:1440, height:900, file:'ssh-plots.png'});
  checks.push('local main and docked SSH conversations decode distinct plots at ./out.png');
  grant(false);
  await side.waitFor({state:'hidden'});
  assert.deepEqual(await plotSize(main), [128,80]);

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
  await writeBrowserResult(join(report, 'result.json'), browser, { family: paired.family, checks, screens, errors });
} catch (error) {
  if (page) {
    await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    await writeFile(join(report, 'failure.txt'), String(error));
  }
  throw error;
} finally {
  try {
    await cleanupAll(() => deviceApi?.dispose(), () => browser?.close(), () => service?.close());
    if (helperCache) await rm(helperCache, { recursive: true, force: true });
  } finally {
    if (sshd && sshd.exitCode === null) {
      sshd.kill('SIGKILL');
      await new Promise(resolve => sshd.once('exit', resolve));
    }
    await cleanupAll(closePaired, ...[root,authorized].map(path => () => rm(path, {recursive:true,force:true})));
  }
}
