import {wireDescriptor, validProtocolIdentity} from './wire-descriptors.mjs';
import {createHash, createPrivateKey, createPublicKey, sign} from 'node:crypto';
import {readFile, writeFile, mkdir, readdir, lstat, open} from 'node:fs/promises';
import {constants} from 'node:fs';
import {spawnSync} from 'node:child_process';
import {resolve, dirname, join, relative, isAbsolute} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const maximumFileBytes = 4 * 1024 ** 3, maximumStoreBytes = 16 * 1024 ** 3;
async function copyPayload(source, destination, executable) {
  const input = await open(source,constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const output = await open(destination,'wx',executable ? 0o700 : 0o600);
    try {
      let copied = 0;
      for await (const chunk of input.createReadStream({autoClose:false,highWaterMark:64*1024})) {
        copied += chunk.length;
        if (copied > maximumFileBytes) throw new Error('Package file exceeds capacity');
        let offset = 0;
        while (offset < chunk.length) {
          const {bytesWritten} = await output.write(chunk,offset,chunk.length-offset);
          if (!bytesWritten) throw new Error('Package copy made no progress');
          offset += bytesWritten;
        }
      }
      await output.sync();
    } finally { await output.close(); }
  } finally { await input.close(); }
}
async function fileDigest(path, limit = maximumFileBytes) {
  const before = await lstat(path);
  if (!before.isFile() || before.isSymbolicLink() || before.size > limit) throw new Error(`Invalid bounded file: ${path}`);
  const file = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const opened = await file.stat();
    if (!opened.isFile() || opened.dev !== before.dev || opened.ino !== before.ino) throw new Error('Package input changed');
    const digest = createHash('sha256');
    let bytes = 0;
    for await (const chunk of file.createReadStream({autoClose:false,highWaterMark:64*1024})) {
      bytes += chunk.length;
      if (bytes > limit) throw new Error('Package file exceeds capacity');
      digest.update(chunk);
    }
    const after = await file.stat();
    if (bytes !== opened.size || after.size !== opened.size || after.mtimeMs !== opened.mtimeMs || after.ctimeMs !== opened.ctimeMs)
      throw new Error('Package input changed during hashing');
    return {bytes,digest:digest.digest('hex')};
  } finally { await file.close(); }
}
const platforms = new Map([['win32', 'windows'], ['linux', 'linux'], ['darwin', 'macos']]);
const architectures = new Map([['x64', 'x86_64'], ['arm64', 'aarch64']]);
const target = `${platforms.get(process.platform)}-${architectures.get(process.arch)}`;
const identifier = value => typeof value === 'string' && /^[a-z0-9_-][a-z0-9_.-]{0,127}$/.test(value) && !value.endsWith('.');
const digest = value => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const portable = path => typeof path === 'string' && path.length > 0 && path.length <= 1024 && path.split('/').length <= 128
  && /^[\x00-\x7f]*$/.test(path) && path.split('/').every(part => part.length > 0 && part.length <= 200
    && !part.startsWith('.') && !part.endsWith('.') && !part.endsWith(' ')
    && !/[\x00-\x1f\\:*?"<>|]/.test(part) && !/^(?:con|prn|aux|nul|conin\$|conout\$|com[1-9]|lpt[1-9])(?:\.|$)/i.test(part));
const fields = (value, names) => value && typeof value === 'object' && !Array.isArray(value)
  && Object.keys(value).length === names.length && names.every(name => Object.hasOwn(value, name));
export function parseManifest(bytes) {
  const source = bytes.toString('utf8'), value = JSON.parse(source), stack = [];
  // JSON.parse discards duplicate keys and integer token spelling; Serde refuses
  // both duplicate fields and floating-point tokens for the manifest's integers.
  for (const token of source.matchAll(/"(?:\\.|[^"\\])*"|[{}\[\]]|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/g)) {
    const spelling = token[0];
    if (spelling === '{') stack.push(new Set());
    else if (spelling === '[') stack.push(null);
    else if (spelling === '}' || spelling === ']') stack.pop();
    else if (token[1] !== undefined && !/^(0|[1-9]\d*)$/.test(spelling)) throw new Error('Invalid package integer token');
    else if (spelling.startsWith('"') && source.slice(token.index + spelling.length).trimStart().startsWith(':')) {
      const key = JSON.parse(spelling), keys = stack.at(-1);
      if (keys.has(key)) throw new Error('Invalid package duplicate field');
      keys.add(key);
    }
  }
  validateManifest(value);
  return value;
}
export function validateManifest(manifest) {
  const fail = () => { throw new Error('Invalid package manifest'); };
  if (!fields(manifest,['format','name','version','target','dependencies','files','exports','requires'])
      || manifest.format !== 2 || !identifier(manifest.name) || typeof manifest.version !== 'string' || !/^[!-~]{1,128}$/.test(manifest.version)
      || !/^(portable|(?:windows|linux|macos)-(?:x86_64|aarch64))$/.test(manifest.target)
      || !Array.isArray(manifest.files) || manifest.files.length < 1 || manifest.files.length > 4096
      || !Array.isArray(manifest.dependencies) || manifest.dependencies.length > 128
      || !Array.isArray(manifest.requires) || manifest.requires.length > 128
      || !manifest.exports || typeof manifest.exports !== 'object' || Array.isArray(manifest.exports) || Object.keys(manifest.exports).length > 128) fail();
  const paths = new Set(); let total = 0;
  for (const file of manifest.files) {
    if (!fields(file,['path','bytes','digest','executable']) || !portable(file.path) || !digest(file.digest)
        || typeof file.executable !== 'boolean' || !Number.isSafeInteger(file.bytes) || file.bytes < 0 || file.bytes > maximumFileBytes
        || paths.has(file.path.toLowerCase())) fail();
    paths.add(file.path.toLowerCase()); total += file.bytes;
  }
  if (total > maximumStoreBytes) fail();
  for (const file of manifest.files) {
    const components = file.path.toLowerCase().split('/');
    for (let end = 1; end < components.length; end++) if (paths.has(components.slice(0,end).join('/'))) fail();
  }
  const trees = new Set();
  for (const [name, item] of Object.entries(manifest.exports)) {
    if (!identifier(name) || !fields(item,item?.index_digest === undefined ? ['kind','path'] : ['kind','path','index_digest']) || !portable(item.path)
        || !['web_assets','executable','application_profile','service_profile','native_addon','payload_tree','process_extension','package_importer'].includes(item.kind)) fail();
    if (item.kind === 'payload_tree') {
      if (!digest(item.index_digest) || trees.has(item.path)) fail();
      trees.add(item.path);
    } else if (item.index_digest != null) fail();
    if (!manifest.files.some(file => item.kind === 'web_assets' ? file.path.startsWith(item.path+'/')
      : file.path === item.path && (item.kind !== 'executable' || file.executable))) fail();
  }
  for (const item of Object.values(manifest.exports)) {
    if (item.kind !== 'payload_tree' && [...trees].some(path => path === item.path
        || item.kind === 'web_assets' && path.startsWith(item.path+'/'))) fail();
  }
  const dependencies = new Set(), interfaces = new Set();
  for (const dependency of manifest.dependencies) {
    if (!fields(dependency,['name','digest']) || !identifier(dependency.name) || !digest(dependency.digest)
        || dependency.name === manifest.name || dependencies.has(dependency.name)) fail();
    dependencies.add(dependency.name);
  }
  for (const required of manifest.requires) {
    if (!fields(required,['name','version']) || !validProtocolIdentity(required.name, required.version) || interfaces.has(required.name)) fail();
    interfaces.add(required.name);
  }
}
async function bounded(path, limit = 1024 * 1024) {
  const stat = await lstat(path);
  if (!stat.isFile() || stat.isSymbolicLink() || stat.size > limit) throw new Error(`Invalid bounded file: ${path}`);
  const bytes = await readFile(path);
  if (bytes.length > limit) throw new Error(`File grew beyond limit: ${path}`);
  return bytes;
}
async function descriptor(directory) {
  return wireDescriptor(join(directory, 'wire-contract.json'));
}
export async function webRequirements() {
  const dirs = ['crates/rsi-api/protocol', 'crates/rsi/web-assets-api'];
  const requirements = new Map();
  for (const rel of dirs) {
    const value = await descriptor(join(root, rel));
    if (requirements.has(value.name)) throw new Error(`Duplicate Host interface: ${value.name}`);
    requirements.set(value.name, value);
  }
  return [...requirements.values()].sort((a,b) => a.name.localeCompare(b.name));
}

async function inspectPayloadTree(treePath) {
  const bytes = await readFile(treePath);
  if (bytes.length < 12 || bytes.subarray(0, 8).toString('ascii') !== 'RSITREE1')
    throw new Error('Invalid Web workbench payload tree magic');
  const headerLen = bytes.readUInt32LE(8);
  const indexEnd = 12 + headerLen;
  if (indexEnd > bytes.length) throw new Error('Invalid Web workbench payload tree header');
  const header = JSON.parse(bytes.subarray(12, indexEnd).toString('utf8'));
  if (header?.format !== 1 || !Array.isArray(header.files) || header.files.length < 1)
    throw new Error('Invalid Web workbench payload tree entries');
  let expected = indexEnd;
  for (const file of header.files) {
    if (!fields(file, ['path', 'bytes', 'digest', 'executable']) || !portable(file.path) || !digest(file.digest))
      throw new Error(`Invalid Web workbench payload entry: ${file?.path}`);
    expected += file.bytes;
  }
  if (expected !== bytes.length) throw new Error('Web workbench payload tree length mismatch');
  return hash(bytes.subarray(0, indexEnd));
}

async function packDirectoryPayloadTree(dirPath) {
  const files = [], chunks = [];
  async function walk(relPrefix, current) {
    const entries = (await readdir(current, {withFileTypes: true})).sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      if (entry.isSymbolicLink()) throw new Error('Web workbench directory cannot contain symlinks');
      const full = join(current, entry.name);
      const rel = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
      if (entry.isDirectory()) await walk(rel, full);
      else if (entry.isFile()) {
        if (!portable(rel)) throw new Error(`Invalid Web workbench path: ${rel}`);
        const data = await readFile(full);
        files.push({path: rel, bytes: data.length, digest: hash(data), executable: false});
        chunks.push(data);
      }
    }
  }
  await walk('', dirPath);
  if (!files.length) throw new Error('Web workbench directory is empty');
  const headerBytes = Buffer.from(JSON.stringify({format: 1, files}), 'utf8');
  const prefix = Buffer.alloc(12);
  prefix.write('RSITREE1', 0, 'ascii');
  prefix.writeUInt32LE(headerBytes.length, 8);
  const indexBuf = Buffer.concat([prefix, headerBytes]);
  return {treeBytes: Buffer.concat([indexBuf, ...chunks]), indexDigest: hash(indexBuf)};
}

export async function assemble(kind, output, input, uninstaller) {
  if (!['core','web','desktop','ssh-helper'].includes(kind) || !isAbsolute(output) || !isAbsolute(input))
    throw new Error('assemble requires core|web|desktop|ssh-helper and absolute output/input paths');
  if (kind === 'core' ? !uninstaller || !isAbsolute(uninstaller) : uninstaller !== undefined)
    throw new Error('core assembly requires an absolute uninstaller input; other packages accept one input');
  if (kind === 'ssh-helper' && process.platform !== 'linux') throw new Error('SSH helper publication requires Linux');
  if (!platforms.has(process.platform) || !architectures.has(process.arch)) throw new Error('Unsupported native target');
  const version = process.env.RSI_RELEASE_VERSION ?? '0.0.1-local';
  if (!/^[!-~]{1,128}$/.test(version)) throw new Error('Invalid package version');
  const manifest = {format:2,name:kind,version,target:kind === 'web' ? 'portable' : target,
    dependencies:[],files:[],exports:{},requires:[]};
  const copies = [];
  let generatedWorkbench = null;
  if (kind === 'web') {
    if (!(await lstat(input)).isDirectory()) throw new Error('Web input must be a directory');
    const names = (await readdir(input)).sort();
    if (names.length > 4096 || !names.includes('rsi-build.json')) throw new Error('Invalid Web bundle');
    let workbenchIndexDigest = null;
    for (const name of names) {
      if (name === 'dsh') continue;
      if (name === 'workbench.tree') {
        workbenchIndexDigest = await inspectPayloadTree(join(input, name));
        copies.push([join(input, name), 'workbench.tree', false]);
        continue;
      }
      copies.push([join(input,name), `assets/${name}`, false]);
    }
    if (!workbenchIndexDigest) {
      if (!names.includes('dsh') || !(await lstat(join(input, 'dsh'))).isDirectory())
        throw new Error('Invalid Web bundle: missing workbench runtime assets');
      generatedWorkbench = await packDirectoryPayloadTree(join(input, 'dsh'));
      workbenchIndexDigest = generatedWorkbench.indexDigest;
    }
    manifest.exports.web = {kind:'web_assets',path:'assets'};
    manifest.exports.workbench = {kind:'payload_tree',path:'workbench.tree',index_digest:workbenchIndexDigest};
    manifest.requires = await webRequirements();
  } else {
    const filename = `${kind === 'core' ? 'rsi' : `rsi-${kind}`}${process.platform === 'win32' ? '.exe' : ''}`;
    copies.push([input, filename, true]);
    manifest.exports[kind] = {kind:'executable',path:filename};
    if (kind === 'core') {
      const tool = `rsi-uninstall${process.platform === 'win32' ? '.exe' : ''}`;
      const launcher = process.platform === 'win32' ? 'uninstall.ps1' : 'uninstall.sh';
      copies.push([uninstaller, tool, true], [join(root, 'scripts', launcher), launcher, process.platform !== 'win32']);
      manifest.exports.uninstaller = {kind:'executable',path:tool};
    }
    if (kind === 'ssh-helper') manifest.requires.push(await descriptor(join(root,'crates/rsi-ssh/protocol')));
    if (kind === 'desktop') {
      manifest.requires.push(await descriptor(join(root,'crates/rsi/web-control')));
    }
  }
  let total = 0;
  // All inputs are inspected before creating the new output directory.
  for (const [source,path,executable] of copies) {
    if (!portable(path)) throw new Error(`Invalid package path: ${path}`);
    if (kind === 'ssh-helper' && (await lstat(source)).size > 128 * 1024 * 1024)
      throw new Error('SSH helper exceeds its 128 MiB transport bound; use a release build or an explicitly stripped artifact');
    const content = await fileDigest(source);
    total += content.bytes;
    if (total > maximumStoreBytes) throw new Error('Package exceeds capacity');
    manifest.files.push({path,...content,executable});
  }
  if (generatedWorkbench) {
    const wbBytes = generatedWorkbench.treeBytes.length;
    total += wbBytes;
    if (wbBytes > maximumFileBytes || total > maximumStoreBytes) throw new Error('Package exceeds capacity');
    manifest.files.push({path:'workbench.tree',bytes:wbBytes,digest:hash(generatedWorkbench.treeBytes),executable:false});
  }
  await mkdir(output); // Never reuse an existing publication.
  for (const [source,path,executable] of copies) {
    await mkdir(dirname(join(output,path)),{recursive:true});
    await copyPayload(source,join(output,path),executable);
  }
  if (generatedWorkbench) {
    await writeFile(join(output,'workbench.tree'),generatedWorkbench.treeBytes,{flag:'wx',mode:0o600});
  }
  // Recheck copied bytes: a producer changing its output during assembly fails.
  await verifyFiles(output,manifest);
  await writeFile(join(output,'package.json'),JSON.stringify(manifest),{flag:'wx'});
  return manifest;
}
async function verifyFiles(directory, manifest) {
  validateManifest(manifest);
  for (const file of manifest.files) {
    let parent = directory;
    for (const component of file.path.split('/').slice(0,-1)) {
      parent = join(parent,component);
      const metadata = await lstat(parent);
      if (!metadata.isDirectory() || metadata.isSymbolicLink())
        throw new Error('Package parent is not a regular directory');
    }
    const content = await fileDigest(join(directory,file.path),file.bytes);
    if (content.bytes !== file.bytes || content.digest !== file.digest) throw new Error('Package file digest differs');
  }
}
export async function signRepository(directory, name, sequence, pem, expectedKey, now = Math.floor(Date.now()/1000)) {
  if (!identifier(name) || !Number.isSafeInteger(sequence) || sequence < 1)
    throw new Error('Invalid repository name or sequence');
  const key = createPrivateKey(pem);
  if (key.asymmetricKeyType !== 'ed25519') throw new Error('Repository signing requires Ed25519');
  const publicKey = createPublicKey(key).export({type:'spki',format:'der'}).subarray(-32).toString('hex');
  if (publicKey !== expectedKey) throw new Error('Signing key differs from pinned repository key');
  const packages = Object.create(null), manifests = [];
  let directories = 0;
  async function visit(path,depth=0) {
    if (depth > 3 || manifests.length > 128 * 8 || ++directories > 4096) throw new Error('Publication bounds');
    const names = await readdir(path);
    if (names.length > 4096) throw new Error('Publication directory bounds');
    if (names.includes('package.json')) {
      const bytes = await bounded(join(path,'package.json'));
      const manifest = parseManifest(bytes);
      await verifyFiles(path,manifest);
      const selected = packages[manifest.name] ??= Object.create(null);
      if (selected[manifest.target]) throw new Error('Duplicate package target');
      const location = relative(directory,join(path,'package.json')).replaceAll('\\','/');
      if (!portable(location)) throw new Error('Invalid published manifest location');
      selected[manifest.target] = {digest:hash(bytes),manifest:location};
      manifests.push(manifest);
      return;
    }
    for (const name of names.sort()) {
      const child = join(path,name), stat = await lstat(child);
      if (stat.isSymbolicLink()) throw new Error('Publication refuses links');
      if (stat.isDirectory()) await visit(child,depth+1);
    }
  }
  await visit(directory);
  if (manifests.length === 0 || Object.keys(packages).length > 128) throw new Error('Repository package bounds');
  for (const manifest of manifests) for (const dependency of manifest.dependencies) {
    const selection = packages[dependency.name]?.[manifest.target] ?? packages[dependency.name]?.portable;
    if (!selection || selection.digest !== dependency.digest) throw new Error('Publication dependency is not exact');
  }
  const payload = Buffer.from(JSON.stringify({format:1,name,sequence,issued:now,expires:now+7*86400,packages}));
  if (payload.length > 1024 * 1024) throw new Error('Repository payload exceeds capacity');
  const envelope = {payload:payload.toString('hex'),signature:sign(null,payload,key).toString('hex')};
  await writeFile(join(directory,'repository.json'),JSON.stringify(envelope),{flag:'wx'});
  return envelope;
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const [operation,...args] = process.argv.slice(2);
  try {
    if (operation === 'assemble' && (args.length === 3 || args.length === 4)) await assemble(...args);
    else if (operation === 'sign' && args.length === 3) await signRepository(args[0],args[1],Number(args[2]),
      process.env.RSI_REPOSITORY_SIGNING_KEY,process.env.RSI_PACKAGE_REPOSITORY_KEY);
    else throw new Error('Usage: packages.mjs assemble KIND OUTPUT INPUT [UNINSTALLER] | sign ROOT NAME SEQUENCE');
  } catch (error) { console.error(error.message); process.exitCode=1; }
}
