import {wireDescriptor, validProtocolIdentity} from './wire-descriptors.mjs';
import {createHash, createPrivateKey, createPublicKey, sign} from 'node:crypto';
import {readFile, writeFile, mkdir, readdir, lstat, open} from 'node:fs/promises';
import {constants} from 'node:fs';
import {spawnSync} from 'node:child_process';
import {resolve, dirname, join, relative, isAbsolute} from 'node:path';
import {fileURLToPath} from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
export const localPackageVersion = '0.0.1-local';
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const maximumFileBytes = 4 * 1024 ** 3, maximumStoreBytes = 16 * 1024 ** 3;
const ARTIFACT_MARKER = Buffer.from('RSI_CORE_ARTIFACT_METADATA_V1\0', 'ascii');
const MAX_ARTIFACT_RECORD = 512;

function isNativeExecutableMagic(header) {
  if (header.length >= 4 && header[0] === 0x7f && header[1] === 0x45 && header[2] === 0x4c && header[3] === 0x46) return true; // ELF
  if (header.length >= 2 && header[0] === 0x4d && header[1] === 0x5a) return true; // PE / MZ
  if (header.length >= 4) {
    const magic = header.readUInt32BE(0);
    if ([0xcafebabe, 0xfeedface, 0xfeedfacf, 0xcefaedfe, 0xcffaedfe].includes(magic)) return true; // Mach-O
  }
  return false;
}

export function extractCoreArtifactMetadata(bytes) {
  let offset = 0;
  let found = null;
  while (offset < bytes.length) {
    const idx = bytes.indexOf(ARTIFACT_MARKER, offset);
    if (idx === -1) break;
    const start = idx + ARTIFACT_MARKER.length;
    const end = bytes.indexOf(0, start);
    if (end === -1 || end - start === 0 || end - start > MAX_ARTIFACT_RECORD) {
      throw new Error('Malformed embedded core artifact metadata');
    }
    const raw = bytes.subarray(start, end).toString('utf8');
    if (found !== null && found !== raw) {
      throw new Error('Conflicting embedded core artifact metadata records');
    }
    found = raw;
    offset = end + 1;
  }
  if (found === null) return null;
  const parsed = JSON.parse(found);
  if (!fields(parsed, ['format', 'target', 'edition', 'capabilities'])
      || parsed.format !== 1
      || !['core', 'full'].includes(parsed.edition)
      || typeof parsed.target !== 'string'
      || !Array.isArray(parsed.capabilities)) {
    throw new Error('Invalid embedded core artifact metadata');
  }
  return parsed;
}

async function inspectCoreExecutable(path) {
  const file = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    let header = Buffer.alloc(0);
    let carry = Buffer.alloc(0);
    let found = null;
    for await (const chunk of file.createReadStream({autoClose:false, highWaterMark:256 * 1024})) {
      if (header.length < 4) {
        header = Buffer.concat([header, chunk.subarray(0, 4 - header.length)]);
      }
      const window = carry.length ? Buffer.concat([carry, chunk]) : chunk;
      let searchFrom = 0;
      while (searchFrom < window.length) {
        const idx = window.indexOf(ARTIFACT_MARKER, searchFrom);
        if (idx === -1) break;
        const start = idx + ARTIFACT_MARKER.length;
        const end = window.indexOf(0, start);
        if (end === -1) {
          if (window.length - start > MAX_ARTIFACT_RECORD) {
            throw new Error('Malformed embedded core artifact metadata');
          }
          break;
        }
        const raw = window.subarray(start, end).toString('utf8');
        if (found !== null && found !== raw) {
          throw new Error('Conflicting embedded core artifact metadata records');
        }
        found = raw;
        searchFrom = end + 1;
      }
      const keep = Math.min(window.length, ARTIFACT_MARKER.length + MAX_ARTIFACT_RECORD);
      carry = Buffer.from(window.subarray(window.length - keep));
    }
    const metadata = found !== null ? extractCoreArtifactMetadata(Buffer.concat([ARTIFACT_MARKER, Buffer.from(found, 'utf8'), Buffer.from([0])])) : null;
    return { metadata, isNativeBinary: isNativeExecutableMagic(header) };
  } finally {
    await file.close();
  }
}

async function fileDigest(path, limit, before, output) {
  before ??= await lstat(path);
  if (!before.isFile() || before.size > limit) throw new Error(`Invalid bounded file: ${path}`);
  const file = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try {
    const opened = await file.stat();
    if (!opened.isFile() || opened.dev !== before.dev || opened.ino !== before.ino ||
        opened.size !== before.size || opened.mtimeMs !== before.mtimeMs || opened.ctimeMs !== before.ctimeMs)
      throw new Error('Package input changed');
    const digest = createHash('sha256');
    let bytes = 0;
    for await (const chunk of file.createReadStream({autoClose:false,highWaterMark:64*1024})) {
      bytes += chunk.length;
      if (bytes > limit) throw new Error('Package file exceeds capacity');
      digest.update(chunk);
      if (output) await output.writeFile(chunk);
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
function portable(path) {
  if (typeof path !== 'string' || !path.length || path.length > 1024 || !/^[\x00-\x7f]*$/.test(path)) return false;
  const parts = path.split('/');
  return parts.length <= 128 && parts.every(part => part.length > 0 && part.length <= 200
    && !part.startsWith('.') && !part.endsWith('.') && !part.endsWith(' ')
    && !/[\x00-\x1f\\:*?"<>|]/.test(part) && !/^(?:con|prn|aux|nul|conin\$|conout\$|com[1-9]|lpt[1-9]) *(?:\.|$)/i.test(part));
}
const inDirectory = (path, directory) => path.startsWith(directory) && path[directory.length] === '/';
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
const requiredManifestFields = ['format','name','version','target','dependencies','files','exports','requires'];
const coreCapabilities = ['auto-review', 'program', 'session-search'];
export function coreCapabilitiesFor(edition, manifestTarget = target) {
  if (edition === 'core') return coreCapabilities.slice();
  if (edition === 'full') {
    const extra = manifestTarget.startsWith('linux-') ? ['browser', 'deploy-check', 'ssh'] : [];
    return [...coreCapabilities, 'extension-agent', 'lsp', ...extra].sort();
  }
  throw new Error(`Invalid core edition: ${edition}`);
}
export function validateManifest(manifest) {
  const fail = () => { throw new Error('Invalid package manifest'); };
  const expectedFields = [...requiredManifestFields];
  if (manifest && Object.hasOwn(manifest, 'edition')) expectedFields.push('edition');
  if (manifest && Object.hasOwn(manifest, 'capabilities')) expectedFields.push('capabilities');
  if (!fields(manifest, expectedFields)
      || manifest.format !== 2 || !identifier(manifest.name) || typeof manifest.version !== 'string' || !/^[!-~]{1,128}$/.test(manifest.version)
      || !/^(portable|(?:windows|linux|macos)-(?:x86_64|aarch64))$/.test(manifest.target)
      || !Array.isArray(manifest.files) || manifest.files.length < 1 || manifest.files.length > 4096
      || !Array.isArray(manifest.dependencies) || manifest.dependencies.length > 128
      || !Array.isArray(manifest.requires) || manifest.requires.length > 128
      || !manifest.exports || typeof manifest.exports !== 'object' || Array.isArray(manifest.exports) || Object.keys(manifest.exports).length > 128) fail();
  if (manifest.edition !== undefined || manifest.capabilities !== undefined) {
    if (manifest.name !== 'core') fail();
    if (!['core', 'full'].includes(manifest.edition)) fail();
    if (manifest.capabilities !== undefined) {
      if (!Array.isArray(manifest.capabilities) || manifest.capabilities.length > 32) fail();
      let previous = null;
      for (const capability of manifest.capabilities) {
        if (!identifier(capability) || (previous !== null && previous >= capability)) fail();
        if (manifest.edition === 'core' && !coreCapabilities.includes(capability)) fail();
        previous = capability;
      }
      if (manifest.edition === 'full' && manifest.capabilities.length === 0) fail();
    } else if (manifest.edition === 'full') fail();
  }
  const paths = new Set(); let total = 0;
  for (const file of manifest.files) {
    if (!fields(file,['path','bytes','digest','executable']) || !portable(file.path) || !digest(file.digest)
        || typeof file.executable !== 'boolean' || !Number.isSafeInteger(file.bytes) || file.bytes < 0 || file.bytes > maximumFileBytes) fail();
    const path = file.path.toLowerCase();
    if (paths.has(path)) fail();
    paths.add(path);
    total += file.bytes;
  }
  if (total > maximumStoreBytes) fail();
  for (const path of paths) {
    for (let slash = path.indexOf('/'); slash >= 0; slash = path.indexOf('/', slash + 1)) {
      if (paths.has(path.slice(0, slash))) fail();
    }
  }
  const trees = new Set();
  for (const [name, item] of Object.entries(manifest.exports)) {
    if (!identifier(name) || !fields(item,item?.index_digest === undefined ? ['kind','path'] : ['kind','path','index_digest']) || !portable(item.path)
        || !['web_assets','executable','application_profile','service_profile','native_addon','payload_tree','process_extension','package_importer'].includes(item.kind)) fail();
    if (item.kind === 'payload_tree') {
      if (!digest(item.index_digest) || trees.has(item.path)) fail();
      trees.add(item.path);
    } else if (item.index_digest != null) fail();
    if (!manifest.files.some(file => item.kind === 'web_assets' ? inDirectory(file.path, item.path)
      : file.path === item.path && (item.kind !== 'executable' || file.executable))) fail();
  }
  for (const item of Object.values(manifest.exports)) {
    if (item.kind === 'payload_tree') continue;
    if (trees.has(item.path)) fail();
    if (item.kind === 'web_assets') {
      for (const path of trees) if (inDirectory(path, item.path)) fail();
    }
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
function descriptor(directory) {
  return wireDescriptor(join(root, directory, 'wire-contract.json'));
}
export function webRequirements() {
  const dirs = [
    'crates/rsi-api/protocol',
    'crates/rsi-api/device-api',
    'crates/rsi-ai/models-api',
    'crates/rsi-settings/api',
    'crates/rsi-workspace/api',
    'crates/rsi/configuration-api',
    'crates/rsi/directory-picker-api',
    'crates/rsi/history-api',
    'crates/rsi/schedule',
    'crates/rsi/navigation-api',
    'crates/rsi/plugin-host-api',
    'crates/rsi/session-api',
    'crates/rsi/session-files',
    'crates/rsi-media/api',
    'crates/rsi/session-surfaces-api',
    'crates/rsi/ui-api',
    'crates/rsi/web-assets-api',
    'crates/rsi/workspace-default-api',
    'crates/rsi/workspace-plugins-api',
    'crates/rsi/workspace-review-api',
  ];
  return dirs.map(descriptor).sort((a,b) => a.name.localeCompare(b.name));
}

async function collectWebTree(currentDir, prefix, copies) {
  const entries = (await readdir(currentDir)).sort();
  if (!prefix) {
    if (entries.length > 4096) throw new Error('Invalid Web bundle');
    for (const file of requiredWebLauncherFiles) {
      if (!entries.includes(file)) throw new Error(`Invalid Web bundle: missing launcher file ${file}`);
    }
    if (!entries.includes('document')) throw new Error('Invalid Web bundle: missing workbench runtime assets');
  }
  for (const name of entries) {
    if (name.startsWith('.')) continue;
    const fullPath = join(currentDir, name);
    const info = await lstat(fullPath);
    if (info.isSymbolicLink()) {
      throw new Error(`Web bundle cannot contain symlinks: ${fullPath}`);
    }
    const rel = prefix ? `${prefix}/${name}` : name;
    if (info.isDirectory()) {
      if (!prefix && name !== 'document' && name !== 'assets') {
        throw new Error(`Invalid Web bundle root entry: ${name}`);
      }
      await collectWebTree(fullPath, rel, copies);
    } else if (info.isFile()) {
      copies.push({source:fullPath, path:`assets/${rel}`, executable:false, info});
      if (copies.length > 4096) throw new Error('Invalid Web bundle: exceeds 4096 files');
    } else {
      throw new Error(`Invalid Web bundle entry: ${fullPath}`);
    }
  }
}

const requiredWebLauncherFiles = [
  'index.html',
  'app.js',
  'launcher.css',
  'plugin-sandbox.html',
  'preview-local.html',
  'logo.svg',
];

export async function assemble(kind, output, input, uninstaller, options = {}) {
  if (!['core','web','desktop','ssh-helper'].includes(kind) || !isAbsolute(output) || !isAbsolute(input))
    throw new Error('assemble requires core|web|desktop|ssh-helper and absolute output/input paths');
  if (kind === 'core' ? !uninstaller || !isAbsolute(uninstaller) : uninstaller !== undefined)
    throw new Error('core assembly requires an absolute uninstaller input; other packages accept one input');
  if (kind === 'ssh-helper' && process.platform !== 'linux') throw new Error('SSH helper publication requires Linux');
  if (!platforms.has(process.platform) || !architectures.has(process.arch)) throw new Error('Unsupported native target');
  const requestedEdition = kind === 'core' ? options?.edition : undefined;
  if (kind !== 'core' && options?.edition !== undefined)
    throw new Error('edition is only valid when assembling a core package');
  if (requestedEdition !== undefined && !['core', 'full'].includes(requestedEdition))
    throw new Error(`Invalid core edition: ${requestedEdition}`);
  let edition = requestedEdition;
  let capabilities;
  if (kind === 'core') {
    const inspected = await inspectCoreExecutable(input);
    if (inspected.metadata) {
      if (inspected.metadata.target !== target) {
        throw new Error(`Core executable target "${inspected.metadata.target}" does not match package target "${target}"`);
      }
      if (requestedEdition !== undefined && inspected.metadata.edition !== requestedEdition) {
        throw new Error(`Core executable was compiled for edition "${inspected.metadata.edition}", cannot package as "${requestedEdition}"`);
      }
      const expectedCaps = coreCapabilitiesFor(inspected.metadata.edition, target);
      if (JSON.stringify(inspected.metadata.capabilities) !== JSON.stringify(expectedCaps)) {
        throw new Error('Core executable embedded capabilities disagree with target edition specification');
      }
      edition = inspected.metadata.edition;
      capabilities = inspected.metadata.capabilities;
    } else if (inspected.isNativeBinary) {
      throw new Error('Core executable is missing embedded RSI_CORE_ARTIFACT_METADATA_V1 metadata');
    } else {
      edition = requestedEdition ?? 'core';
      capabilities = coreCapabilitiesFor(edition, target);
    }
  }
  const version = process.env.RSI_RELEASE_VERSION ?? localPackageVersion;
  if (!/^[!-~]{1,128}$/.test(version)) throw new Error('Invalid package version');
  const manifest = {format:2,name:kind,version,target:kind === 'web' ? 'portable' : target,
    ...(edition !== undefined ? {edition, capabilities} : {}),
    dependencies:[],files:[],exports:{},requires:[]};
  const copies = [];
  if (kind === 'web') {
    const inputStat = await lstat(input);
    if (!inputStat.isDirectory() || inputStat.isSymbolicLink()) {
      throw new Error('Web input must be a regular directory');
    }
    await collectWebTree(input, '', copies);
    if (!copies.some(file => file.path === 'assets/document/index.html')) {
      throw new Error('Invalid Web bundle: missing workbench runtime index.html');
    }
    manifest.exports.web = {kind:'web_assets',path:'assets'};
    manifest.exports.workbench = {kind:'web_assets',path:'assets/document'};
    manifest.requires = webRequirements();
  } else {
    const filename = `${kind === 'core' ? 'rsi' : `rsi-${kind}`}${process.platform === 'win32' ? '.exe' : ''}`;
    copies.push({source:input, path:filename, executable:true});
    manifest.exports[kind] = {kind:'executable',path:filename};
    if (kind === 'core') {
      const tool = `rsi-uninstall${process.platform === 'win32' ? '.exe' : ''}`;
      const launcher = process.platform === 'win32' ? 'uninstall.ps1' : 'uninstall.sh';
      copies.push({source:uninstaller, path:tool, executable:true},
        {source:join(root,'scripts',launcher), path:launcher, executable:process.platform !== 'win32'});
      manifest.exports.uninstaller = {kind:'executable',path:tool};
    }
    if (kind === 'ssh-helper') manifest.requires.push(descriptor('crates/rsi-ssh/protocol'));
    if (kind === 'desktop') {
      manifest.requires.push(descriptor('crates/rsi/web-control'));
    }
  }
  let total = 0;
  // All inputs are inspected before creating the new output directory.
  for (const file of copies) {
    const {source,path} = file;
    if (!portable(path)) throw new Error(`Invalid package path: ${path}`);
    const info = file.info ??= await lstat(source);
    if (!info.isFile() || info.size > maximumFileBytes) throw new Error(`Invalid bounded file: ${source}`);
    if (kind === 'ssh-helper' && info.size > 128 * 1024 * 1024)
      throw new Error('SSH helper exceeds its 128 MiB transport bound; use a release build or an explicitly stripped artifact');
    total += info.size;
    if (total > maximumStoreBytes) throw new Error('Package exceeds capacity');
  }
  await mkdir(output); // Never reuse an existing publication.
  for (const {source,path,executable,info} of copies) {
    const to = join(output,path);
    await mkdir(dirname(to),{recursive:true});
    const payload = await open(to,'wx',executable ? 0o700 : 0o600);
    try {
      const content = await fileDigest(source, info.size, info, payload);
      await payload.sync();
      manifest.files.push({path,...content,executable});
    } finally { await payload.close(); }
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
    if (operation === 'assemble') {
      let edition;
      const positional = [];
      for (let i = 0; i < args.length; i++) {
        if (args[i] === '--edition' && edition === undefined && i + 1 < args.length) edition = args[++i];
        else positional.push(args[i]);
      }
      if (positional.length === 3 || positional.length === 4)
        await assemble(positional[0], positional[1], positional[2], positional[3], edition ? {edition} : {});
      else throw new Error('Usage: packages.mjs assemble KIND OUTPUT INPUT [UNINSTALLER] [--edition core|full] | sign ROOT NAME SEQUENCE');
    }
    else if (operation === 'sign' && args.length === 3) await signRepository(args[0],args[1],Number(args[2]),
      process.env.RSI_REPOSITORY_SIGNING_KEY,process.env.RSI_PACKAGE_REPOSITORY_KEY);
    else throw new Error('Usage: packages.mjs assemble KIND OUTPUT INPUT [UNINSTALLER] [--edition core|full] | sign ROOT NAME SEQUENCE');
  } catch (error) { console.error(error.message); process.exitCode=1; }
}
