import {openSync, readSync, closeSync, readdirSync, readFileSync} from 'node:fs';
import {join, relative} from 'node:path';

export const validProtocolIdentity = (name, version) => typeof name === 'string'
  && /^[a-z][a-z0-9_.-]{0,127}$/.test(name) && Number.isInteger(version) && version >= 1 && version <= 0xffff_ffff;

export function wireDescriptor(path, expectedName) {
  const file = openSync(path, 'r');
  const buffer = Buffer.alloc(1025);
  let length = 0;
  try {
    while (length < buffer.length) {
      const read = readSync(file, buffer, length, buffer.length - length, null);
      if (!read) break;
      length += read;
    }
  } finally { closeSync(file); }
  if (length > 1024) throw new Error('Wire declaration exceeds capacity');
  const bytes = buffer.subarray(0, length);
  const declaration = JSON.parse(bytes);
  const {name, version} = declaration;
  if (Object.keys(declaration).sort().join(',') !== 'name,version' || !validProtocolIdentity(name, version)
    || (expectedName && name !== expectedName)) throw new Error('Invalid wire declaration');
  return Object.freeze({name, version});
}

// Keep the unbundled launcher usable from the same checked-in document in Vite.
export function verifyDesktopDocument(html) {
  const declaration = new URL('../../crates/rsi/desktop-bridge/wire-contract.json', import.meta.url);
  const {name,version} = wireDescriptor(declaration, 'rsi.desktop.bridge');
  const marker = 'name="rsi-desktop-bridge"';
  if (!html.includes(`<meta ${marker} content="${name}/${version}">`)
    || html.indexOf(marker) !== html.lastIndexOf(marker)) {
    throw new Error(`The workbench document must declare ${name}/${version} once`);
  }
}

const WIRE_TOKEN = /\brsi-[a-z0-9-]+\/\d+\b/g;

// Enforce a single source of truth between Rust wire-contract.json descriptors,
// packages.mjs webRequirements(), and apps/web/src/kernel/wire-contracts.ts.
export function verifyWebWireContracts(webSrcDir, requirements) {
  const expected = requirements.map(({name, version}) => `${name}/${version}`).sort();
  const registryPath = join(webSrcDir, 'kernel', 'wire-contracts.ts');
  const registrySource = readFileSync(registryPath, 'utf8');
  const declared = [...new Set([...registrySource.matchAll(WIRE_TOKEN)].map(match => match[0]))].sort();

  const missing = expected.filter(id => !declared.includes(id));
  const extra = declared.filter(id => !expected.includes(id));
  if (missing.length || extra.length) {
    throw new Error(
      `Web wire-contract drift detected between wire-contract.json/webRequirements() and apps/web/src/kernel/wire-contracts.ts`
      + (missing.length ? ` | missing: ${missing.join(', ')}` : '')
      + (extra.length ? ` | unexpected: ${extra.join(', ')}` : ''),
    );
  }

  const stray = [];
  function walk(dir) {
    for (const entry of readdirSync(dir, {withFileTypes: true})) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile() && entry.name.endsWith('.ts') && full !== registryPath) {
        const source = readFileSync(full, 'utf8');
        const matches = [...source.matchAll(WIRE_TOKEN)].map(m => m[0]);
        if (matches.length) {
          stray.push(`${relative(webSrcDir, full).replaceAll('\\', '/')}: ${[...new Set(matches)].join(', ')}`);
        }
      }
    }
  }
  walk(webSrcDir);
  if (stray.length) {
    throw new Error(
      `Hardcoded wire-contract version(s) found outside apps/web/src/kernel/wire-contracts.ts: ${stray.join('; ')}`,
    );
  }
  return expected;
}
