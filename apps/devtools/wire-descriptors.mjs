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
  const source = buffer.subarray(0, length).toString('utf8');
  // Enforce the exact plain-string, non-duplicate-key, plain-positive-integer
  // grammar used by crates/rsi-api/contract-build so producer and consumer never diverge.
  const seenKeys = new Set();
  for (const token of source.matchAll(/"(?:\\.|[^"\\])*"|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)/g)) {
    const spelling = token[0];
    if (spelling.startsWith('"')) {
      if (spelling.includes('\\') || /[\x00-\x1f]/.test(spelling)) {
        throw new Error('Invalid wire declaration string');
      }
      if (source.slice(token.index + spelling.length).trimStart().startsWith(':')) {
        const key = spelling.slice(1, -1);
        if (seenKeys.has(key)) throw new Error('Invalid wire declaration duplicate field');
        seenKeys.add(key);
      }
    } else if (token[1] !== undefined && !/^[1-9]\d*$/.test(spelling)) {
      throw new Error('Invalid wire declaration version');
    }
  }
  const declaration = JSON.parse(source);
  const {name, version} = declaration;
  if (!declaration || typeof declaration !== 'object' || Array.isArray(declaration)
    || Object.keys(declaration).sort().join(',') !== 'name,version' || !validProtocolIdentity(name, version)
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

export const WEB_WIRE_CONTRACT_BINDINGS = Object.freeze({
  MODELS_API: 'rsi-ai-models-api',
  DEVICE_API: 'rsi-api-device-api',
  API_PROTOCOL: 'rsi-api-protocol',
  CONFIG_API: 'rsi-configuration-api',
  DIRECTORY_PICKER_API_CONTRACT: 'rsi-directory-picker-api',
  HISTORY_API: 'rsi-history-api',
  SCHEDULE_API: 'rsi-schedule',
  NAVIGATION_API: 'rsi-navigation-api',
  PLUGIN_HOST_API: 'rsi-plugin-host-api',
  SESSION_API: 'rsi-session-api',
  FILES_API: 'rsi-session-files',
  MEDIA_API: 'rsi-media-api',
  SESSION_SURFACES_API: 'rsi-session-surfaces-api',
  SETTINGS_API: 'rsi-settings-api',
  UI_API: 'rsi-ui-api',
  WEB_ASSETS_API: 'rsi-web-assets-api',
  WORKSPACE_API: 'rsi-workspace-api',
  WORKSPACE_DEFAULT_API: 'rsi-workspace-default-api',
  WORKSPACE_PLUGINS_API: 'rsi-workspace-plugins-api',
  WORKSPACE_REVIEW_API: 'rsi-workspace-review-api',
});

const WIRE_TOKEN = /\brsi[.-][a-z0-9_.-]+\/\d+\b/g;
const EXPORT_BINDING = /export\s+const\s+([A-Z0-9_]+)\s*=\s*(["'])([^"']+)\2\s*;/g;
const SOURCE_EXT = /\.(?:[cm]?ts|tsx|[cm]?js|jsx)$/;

function stripComments(source) {
  let out = '';
  let i = 0;
  while (i < source.length) {
    const ch = source[i];
    const next = source[i + 1];
    if (ch === '"' || ch === "'" || ch === '`') {
      const quote = ch;
      out += ch;
      i += 1;
      while (i < source.length) {
        const c = source[i];
        out += c;
        i += 1;
        if (c === '\\' && i < source.length) {
          out += source[i];
          i += 1;
        } else if (c === quote) {
          break;
        }
      }
      continue;
    }
    if (ch === '/' && next === '/') {
      i += 2;
      while (i < source.length && source[i] !== '\n') i += 1;
      continue;
    }
    if (ch === '/' && next === '*') {
      i += 2;
      while (i + 1 < source.length && !(source[i] === '*' && source[i + 1] === '/')) {
        if (source[i] === '\n') out += '\n';
        i += 1;
      }
      i += 2;
      continue;
    }
    out += ch;
    i += 1;
  }
  return out;
}

// Enforce a single source of truth between Rust wire-contract.json descriptors,
// packages.mjs webRequirements(), and named exports in apps/web/src/kernel/wire-contracts.ts.
export function verifyWebWireContracts(webSrcDir, requirements) {
  const versionByName = new Map();
  for (const {name, version} of requirements) {
    if (versionByName.has(name)) {
      throw new Error(`Duplicate wire requirement: ${name}`);
    }
    versionByName.set(name, `${name}/${version}`);
  }

  const registryPath = join(webSrcDir, 'kernel', 'wire-contracts.ts');
  const strippedRegistry = stripComments(readFileSync(registryPath, 'utf8'));
  const declared = new Map();
  for (const match of strippedRegistry.matchAll(EXPORT_BINDING)) {
    const [, symbol, , value] = match;
    if (declared.has(symbol)) {
      throw new Error(`Duplicate wire-contract export in wire-contracts.ts: ${symbol}`);
    }
    declared.set(symbol, value);
  }

  const errors = [];
  const boundNames = new Set(Object.values(WEB_WIRE_CONTRACT_BINDINGS));
  for (const name of versionByName.keys()) {
    if (!boundNames.has(name)) {
      errors.push(`unbound requirement: ${name}`);
    }
  }
  for (const [symbol, protocolName] of Object.entries(WEB_WIRE_CONTRACT_BINDINGS)) {
    const expectedValue = versionByName.get(protocolName);
    if (!expectedValue) {
      errors.push(`binding ${symbol} expects missing requirement ${protocolName}`);
      continue;
    }
    const actualValue = declared.get(symbol);
    if (actualValue !== expectedValue) {
      errors.push(
        `${symbol} expected ${expectedValue}, found ${actualValue ?? '<missing>'}`,
      );
    }
  }
  for (const [symbol, value] of declared.entries()) {
    if (!(symbol in WEB_WIRE_CONTRACT_BINDINGS)) {
      errors.push(`unexpected export ${symbol}=${value}`);
    }
  }
  if (errors.length) {
    throw new Error(
      `Web wire-contract drift detected between wire-contract.json/webRequirements() and apps/web/src/kernel/wire-contracts.ts: ${errors.join('; ')}`,
    );
  }

  const stray = [];
  function walk(dir) {
    for (const entry of readdirSync(dir, {withFileTypes: true})) {
      const full = join(dir, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile() && SOURCE_EXT.test(entry.name) && full !== registryPath) {
        const source = stripComments(readFileSync(full, 'utf8'));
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
  return [...versionByName.values()].sort();
}
