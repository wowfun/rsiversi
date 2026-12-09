import { readFile, realpath, open, lstat } from 'node:fs/promises';
import { createReadStream } from 'node:fs';
import { createHash } from 'node:crypto';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
export async function selectPairedBundle(environment = process.env) {
  const selectedBinary = environment.RSI_WEB_BINARY;
  const selectedAssets = environment.RSI_WEB_ASSETS;
  if (Boolean(selectedBinary) !== Boolean(selectedAssets)) throw new Error('Supply both RSI_WEB_BINARY and RSI_WEB_ASSETS from one paired publication');
  let bundle = environment.RSI_PAIRED_BUNDLE;
  if (!bundle && !selectedBinary) {
    const targetRoot = environment.CARGO_TARGET_DIR
      ? resolve(root, environment.CARGO_TARGET_DIR)
      : join(root, 'target');
    const record = join(targetRoot, 'rsi-app/web/current');
    const info = await lstat(record);
    if (!info.isFile() || info.isSymbolicLink()) throw new Error('Current publication record must be an ordinary file');
    const file = await open(record, 'r');
    let current;
    try {
      // Application publication grammar: apps/devtools/README.md.
      const bytes = Buffer.alloc(22);
      const {bytesRead} = await file.read(bytes, 0, bytes.length, 0);
      current = bytes.subarray(0, bytesRead).toString('utf8');
    } finally { await file.close(); }
    if (!/^[0-9]{20}\n$/.test(current)) throw new Error('Invalid current publication identifier');
    bundle = join(targetRoot, 'rsi-app/web/generations', current.trim(), 'bundle');
  }
  bundle = resolve(bundle ?? dirname(selectedBinary));
  const name = process.platform === 'win32' ? 'rsi.exe' : 'rsi';
  const binary = await realpath(selectedBinary ?? join(bundle, name)).catch(() => { throw new Error('Build paired artifacts first: cargo run --locked -p rsi-app-tools -- fixture-dist web --debug'); });
  const assets = await realpath(selectedAssets ?? join(bundle, 'assets'));
  if (environment.RSI_PAIRED_BUNDLE && selectedBinary &&
      (binary !== await realpath(join(bundle,name)) || assets !== await realpath(join(bundle,'assets')))) {
    throw new Error('Conflicting RSI_PAIRED_BUNDLE and RSI_WEB_BINARY/RSI_WEB_ASSETS overrides');
  }
  return {bundle:dirname(binary),binary,assets,name};
}
async function optionalText(path) {
  try { return await readFile(path, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return null; throw error; }
}

async function binaryDigest(binary) {
  const hash = createHash('sha256');
  for await (const bytes of createReadStream(binary)) hash.update(bytes);
  return hash.digest('hex');
}

export async function verifyPairedBundle({binary,assets,name}) {
  let digest;
  const sha256 = () => digest ??= binaryDigest(binary);
  const receiptRaw = await optionalText(join(dirname(binary), 'receipt.json'));
  if (receiptRaw === null) {
    return { binary, assets, receipt: null, family: null, sha256 };
  }
  const receipt = JSON.parse(receiptRaw);
  if (receipt.format !== 2 || !['web', 'desktop'].includes(receipt.kind)) {
    throw new Error('Fixture receipt must describe a format-2 web or desktop bundle');
  }
  const bootstrapRaw = await optionalText(join(assets, 'rsi-build.json'));
  if (bootstrapRaw !== null) {
    const bootstrap = JSON.parse(bootstrapRaw);
    if (!/^[a-f0-9]{64}$/.test(receipt.family_sha256) || bootstrap.family_sha256 !== receipt.family_sha256) {
      throw new Error('Fixture binary and assets must belong to the same paired publication');
    }
  }
  if (Object.hasOwn(receipt.artifacts ?? {}, name) && await sha256() !== receipt.artifacts[name]) {
    throw new Error('Fixture binary digest differs from the publication receipt');
  }
  return { binary, assets, receipt, family: receipt.family_sha256 ?? null, sha256 };
}
