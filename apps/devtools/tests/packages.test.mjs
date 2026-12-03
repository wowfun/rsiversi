import test from 'node:test';
import assert from 'node:assert/strict';
import {mkdtemp, writeFile, readFile, rm, mkdir, truncate, stat} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {join, resolve, dirname, basename} from 'node:path';
import {generateKeyPairSync, verify, createHash} from 'node:crypto';
import {assemble, signRepository, webRequirements, validateManifest, parseManifest} from '../packages.mjs';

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
    await writeFile(join(root,'desktop-input'),'native');
    const desktop = await assemble('desktop',join(root,'desktop'),join(root,'desktop-input'));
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

test('Web requires the exact zero-WASM launcher Host interfaces and packages a verified workbench payload tree', async () => {
  const required = await webRequirements();
  assert.deepEqual(
    required.map(item => item.name),
    [
      'rsi-api-protocol',
      'rsi-session-surfaces-api',
      'rsi-web-assets-api',
      'rsi-workspace-plugins-api',
    ],
  );
  for (const item of required) {
    assert.equal(typeof item.version, 'number');
    assert.ok(item.version >= 1);
  }
  const root = await mkdtemp(join(tmpdir(), 'rsi-package-'));
  try {
    const incomplete = join(root, 'incomplete');
    await mkdir(incomplete);
    await writeFile(join(incomplete, 'rsi-build.json'), '{}');
    await writeFile(join(incomplete, 'index.html'), '<!doctype html>');
    await assert.rejects(
      assemble('web', join(root, 'bad-out'), incomplete),
      /missing workbench runtime assets/,
    );

    const complete = join(root, 'complete');
    await mkdir(complete, {recursive: true});
    await writeFile(join(complete, 'rsi-build.json'), '{}');
    await writeFile(join(complete, 'index.html'), '<!doctype html>');
    const wbHtml = Buffer.from('<!doctype html><title>Workbench</title>', 'utf8');
    const wbHeader = Buffer.from(
      JSON.stringify({
        format: 1,
        files: [{path: 'index.html', bytes: wbHtml.length, digest: createHash('sha256').update(wbHtml).digest('hex'), executable: false}],
      }),
      'utf8',
    );
    const wbPrefix = Buffer.alloc(12);
    wbPrefix.write('RSITREE1', 0, 'ascii');
    wbPrefix.writeUInt32LE(wbHeader.length, 8);
    await writeFile(join(complete, 'workbench.tree'), Buffer.concat([wbPrefix, wbHeader, wbHtml]));
    const manifest = await assemble('web', join(root, 'web-out'), complete);
    assert.deepEqual(manifest.exports.web, {kind: 'web_assets', path: 'assets'});
    assert.equal(manifest.exports.workbench?.kind, 'payload_tree');
    assert.equal(manifest.exports.workbench?.path, 'workbench.tree');
    assert.match(manifest.exports.workbench?.index_digest ?? '', /^[a-f0-9]{64}$/);
    assert.ok(manifest.files.some(file => file.path === 'workbench.tree'));
    assert.ok(!manifest.files.some(file => file.path === 'assets/workbench.tree'));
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
