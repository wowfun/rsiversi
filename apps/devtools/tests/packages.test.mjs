import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp, writeFile, readFile, rm, mkdir, truncate, stat, symlink} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join, resolve, dirname, basename} from 'node:path';
import {fileURLToPath} from 'node:url';
import {generateKeyPairSync, verify, createHash} from 'node:crypto';
import {assemble, signRepository, validateManifest, parseManifest} from '../packages.mjs';

async function cleanup(root) {
  const absolute = resolve(root);
  assert.equal(dirname(absolute),resolve(tmpdir()));
  assert.ok(basename(absolute).startsWith('rsi-package-'));
  await rm(absolute,{recursive:true,force:true});
}
test('independent native package and pinned signing preserve exact executable bytes', async () => {
  const root = await mkdtemp(join(tmpdir(),'rsi-package-'));
  try {
    const source = join(root,'input'), repository = join(root,'repository');
    await writeFile(source,'fixture executable');
    await mkdir(repository);
    const manifest = await assemble('core', join(repository,'core'), source, source);
    assert.equal(manifest.edition, 'core');
    assert.deepEqual(manifest.capabilities, ['auto-review', 'program', 'session-search']);
    const fullManifest = await assemble('core', join(root,'core-full'), source, source, {edition:'full'});
    assert.equal(fullManifest.edition, 'full');
    assert.deepEqual(
      fullManifest.capabilities,
      process.platform === 'linux'
        ? ['auto-review', 'browser', 'deploy-check', 'extension-agent', 'lsp', 'program', 'session-search', 'ssh']
        : ['auto-review', 'extension-agent', 'lsp', 'program', 'session-search'],
    );
    const uninstaller = process.platform === 'win32' ? 'rsi-uninstall.exe' : 'rsi-uninstall';
    const launcher = process.platform === 'win32' ? 'uninstall.ps1' : 'uninstall.sh';
    assert.deepEqual(manifest.exports.uninstaller,{kind:'executable',path:uninstaller});
    assert(manifest.files.some(file=>file.path===launcher));
    assert(manifest.files.some(file=>file.path===uninstaller && file.executable));
    const {privateKey,publicKey} = generateKeyPairSync('ed25519');
    const pem = privateKey.export({type:'pkcs8',format:'pem'});
    const pin = publicKey.export({type:'spki',format:'der'}).subarray(-32).toString('hex');
    await assert.rejects(signRepository(repository,'fixture',1,pem,'0'.repeat(64)),/pinned/);
    const envelope = await signRepository(repository,'fixture',1,pem,pin,1000);
    const payload = Buffer.from(envelope.payload,'hex');
    assert.ok(verify(null,payload,publicKey,Buffer.from(envelope.signature,'hex')));
    const index = JSON.parse(payload);
    const bytes = await readFile(join(repository,'core','package.json'));
    assert.equal(index.packages.core[manifest.target].digest,createHash('sha256').update(bytes).digest('hex'));
    assert.deepEqual(manifest.requires,[]);
    await assert.rejects(assemble('core', join(repository,'core'), source, source),/exist/i);
    await writeFile(join(repository,'core',manifest.files[0].path),'tampered');
    await assert.rejects(signRepository(repository,'fixture',2,pem,pin),/digest/);
  } finally { await cleanup(root); }
});

test('Desktop publication remains independent when Web is updated', async () => {
  const root = await mkdtemp(join(tmpdir(),'rsi-package-'));
  try {
    const directory = join(root,'web');
    await mkdir(directory);
    const content = Buffer.from('file');
    const file = {path:'asset',bytes:4,digest:createHash('sha256').update(content).digest('hex'),executable:false};
    await writeFile(join(directory,'asset'),content);
    const web = {format:2,name:'web',target:'portable',version:'1',files:[file],dependencies:[],exports:{},requires:[]};
    await writeFile(join(directory,'package.json'),JSON.stringify(web));
    const payload = Buffer.concat([Buffer.alloc(64 * 1024, 1), Buffer.alloc(64 * 1024, 2), Buffer.from('end')]);
    await writeFile(join(root,'desktop-input'),payload);
    const desktop = await assemble('desktop',join(root,'desktop'),join(root,'desktop-input'));
    const [published] = desktop.files;
    assert.equal(published.bytes, payload.length);
    assert.equal(published.digest, createHash('sha256').update(payload).digest('hex'));
    assert.deepEqual(await readFile(join(root,'desktop',published.path)),payload);
    assert.equal(desktop.requires[0].name,'rsi.web.control');
    assert.deepEqual(desktop.dependencies,[]);
    web.version = '2';
    await writeFile(join(directory,'package.json'),JSON.stringify(web));
    const {privateKey,publicKey} = generateKeyPairSync('ed25519');
    await signRepository(root,'fixture',1,privateKey.export({type:'pkcs8',format:'pem'}),
      publicKey.export({type:'spki',format:'der'}).subarray(-32).toString('hex'));
  } finally { await cleanup(root); }
});

test('SSH helper is an independent Linux package with its own required interface', async () => {
  const root = await mkdtemp(join(tmpdir(),'rsi-package-'));
  try {
    const input = join(root,'helper');
    await writeFile(input,'fixture helper');
    if (process.platform !== 'linux') {
      await assert.rejects(assemble('ssh-helper',join(root,'package'),input),/requires Linux/);
      return;
    }
    const manifest = await assemble('ssh-helper',join(root,'package'),input);
    assert.equal(manifest.requires.length,1);
    assert.equal(manifest.requires[0].name,'rsi.ssh.helper');
    assert.deepEqual(manifest.dependencies,[]);
    assert.equal(manifest.exports['ssh-helper'].path,'rsi-ssh-helper');
    await truncate(input,128 * 1024 * 1024 + 1);
    const rejected = join(root,'oversized');
    await assert.rejects(assemble('ssh-helper',rejected,input),/128 MiB transport bound/);
    await assert.rejects(stat(rejected),{code:'ENOENT'});
  } finally { await cleanup(root); }
});

test('Web requires the Host interfaces used by its packaged launcher and workbench', async () => {
  const root = await mkdtemp(join(tmpdir(), 'rsi-package-'));
  try {
    const incomplete = join(root, 'incomplete');
    await mkdir(incomplete);
    for (const name of ['index.html', 'app.js', 'launcher.css', 'plugin-sandbox.html', 'preview-local.html', 'logo.svg']) {
      await writeFile(join(incomplete, name), 'stub');
    }
    await assert.rejects(
      assemble('web', join(root, 'bad-out'), incomplete),
      /missing workbench runtime assets/,
    );

    const complete = join(root, 'complete');
    await mkdir(complete);
    const { spawnSync } = await import('node:child_process');
    const webBuildScript = fileURLToPath(new URL('../../web/build.mjs', import.meta.url));
    const built = spawnSync(process.execPath, [webBuildScript, complete, '--dev'], { encoding: 'utf8' });
    assert.equal(built.status, 0, built.stderr || built.stdout);

    const manifest = await assemble('web', join(root, 'web-out'), complete);
    const interfaces = new Set();
    for (const file of manifest.files.filter(file => file.path.endsWith('.js'))) {
      const source = await readFile(join(root, 'web-out', file.path), 'utf8');
      for (const match of source.matchAll(/\brsi-[a-z0-9-]+\/\d+\b/g)) interfaces.add(match[0]);
    }
    assert.deepEqual(manifest.requires.map(({name, version}) => name + '/' + version).sort(), [...interfaces].sort());
    assert.deepEqual(manifest.exports.web, {kind: 'web_assets', path: 'assets'});
    assert.deepEqual(manifest.exports.workbench, {kind: 'web_assets', path: 'assets/document'});
    for (const path of ['index.html', 'plugin-sandbox.html', 'preview-local.html',
      'document/assets/workbench.js', 'document/assets/kernel/mux-client.js',
      'document/index.html', 'document/assets/main.js', 'document/assets/workbench.css']) {
      const packaged = manifest.exports.web.path + '/' + path;
      assert.ok(manifest.files.some(file => file.path === packaged), packaged);
      assert.deepEqual(await readFile(join(root, 'web-out', packaged)), await readFile(join(complete, path)));
    }
    assert(!manifest.files.some(file => file.path.startsWith('assets/assets/')));
    await mkdir(join(complete, 'private'));
    await assert.rejects(assemble('web', join(root, 'extra-tree'), complete), /Invalid Web bundle root entry: private/);
    await rm(join(complete, 'private'), {recursive: true});
    await symlink(incomplete, join(complete, 'document', 'assets', 'redirect'), process.platform === 'win32' ? 'junction' : 'dir');
    await assert.rejects(assemble('web', join(root, 'redirect'), complete), /symlink/);
  } finally {
    await cleanup(root);
  }
});

test('publisher and consumer share manifest acceptance cases', async () => {
  const cases = JSON.parse(await readFile(new URL('../../../crates/rsi/packages/manifest-conformance.json', import.meta.url)));
  for (const sample of cases) {
    if (sample.valid) assert.doesNotThrow(() => validateManifest(sample.manifest), sample.name);
    else assert.throws(() => validateManifest(sample.manifest), /Invalid package/, sample.name);
  }
});

test('signing refuses JSON forms rejected by Serde integer and duplicate-field admission', async () => {
  const [sample] = JSON.parse(await readFile(new URL('../../../crates/rsi/packages/manifest-conformance.json', import.meta.url)));
  const valid = JSON.stringify(sample.manifest);
  assert.doesNotThrow(() => parseManifest(Buffer.from(valid)));
  assert.throws(() => parseManifest(Buffer.from(valid.replace('"format":2', '"format":2.0'))), /integer/);
  assert.throws(() => parseManifest(Buffer.from(valid.replace('"format":2', '"format":2,"format":2'))), /duplicate/);
});

test('protocol identities follow the shared Rust corpus independently of package names', async () => {
  const {validProtocolIdentity} = await import('../wire-descriptors.mjs');
  const cases = JSON.parse(await readFile(new URL('../../../crates/rsi-api/protocol/descriptor-conformance.json',import.meta.url),'utf8'));
  for (const item of cases) assert.equal(validProtocolIdentity(item.name,item.version),item.valid,JSON.stringify(item));
});

test('core assembly verifies embedded binary artifact metadata and rejects mislabeled binaries', async () => {
  const root = await mkdtemp(join(tmpdir(), 'rsi-package-'));
  try {
    const plat = new Map([['win32', 'windows'], ['linux', 'linux'], ['darwin', 'macos']]).get(process.platform);
    const arch = new Map([['x64', 'x86_64'], ['arm64', 'aarch64']]).get(process.arch);
    const target = `${plat}-${arch}`;
    const fullCaps = process.platform === 'linux'
      ? ['auto-review', 'browser', 'deploy-check', 'extension-agent', 'lsp', 'program', 'session-search', 'ssh']
      : ['auto-review', 'extension-agent', 'lsp', 'program', 'session-search'];

    const elfHeader = Buffer.from([0x7f, 0x45, 0x4c, 0x46, 0x02, 0x01, 0x01, 0x00]);
    const uninstaller = join(root, 'uninstaller');
    await writeFile(uninstaller, 'stub-uninstaller');

    // Native binary missing embedded metadata is refused.
    const unmarked = join(root, 'unmarked-elf');
    await writeFile(unmarked, Buffer.concat([elfHeader, Buffer.from('no-metadata')]));
    await assert.rejects(assemble('core', join(root, 'out-unmarked'), unmarked, uninstaller), /missing embedded/);

    // Core-marked binary packaged as Full is refused.
    const coreMeta = JSON.stringify({format: 1, target, edition: 'core', capabilities: ['auto-review', 'program', 'session-search']});
    const coreBin = join(root, 'core-elf');
    await writeFile(coreBin, Buffer.concat([elfHeader, Buffer.from(`RSI_CORE_ARTIFACT_METADATA_V1\0${coreMeta}\0`)]));
    await assert.rejects(
      assemble('core', join(root, 'out-mislabeled'), coreBin, uninstaller, {edition: 'full'}),
      /compiled for edition "core", cannot package as "full"/,
    );

    const packagedCore = await assemble('core', join(root, 'out-core-auto'), coreBin, uninstaller);
    assert.deepEqual(packagedCore.capabilities, ['auto-review', 'program', 'session-search']);

    // Full-marked binary derives edition & capabilities automatically without needing an explicit option.
    const fullMeta = JSON.stringify({format: 1, target, edition: 'full', capabilities: fullCaps});
    const fullBin = join(root, 'full-elf');
    await writeFile(fullBin, Buffer.concat([elfHeader, Buffer.from(`RSI_CORE_ARTIFACT_METADATA_V1\0${fullMeta}\0`)]));
    const manifest = await assemble('core', join(root, 'out-full-auto'), fullBin, uninstaller);
    assert.equal(manifest.edition, 'full');
    assert.deepEqual(manifest.capabilities, fullCaps);
  } finally {
    await cleanup(root);
  }
});
