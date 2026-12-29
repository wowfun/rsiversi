import {referenceGateway} from './shell-process.mjs';
import {countExecutions} from './ceremony-v8.mjs';

// Match the first operation in each admission, before any short-circuit
// rejection. Local names in the Mux bundle vary with the minifier.
const owners = {
  native: {
    url: /\/document\/assets\/workbench\.js(?:\?|$)/,
    sites: {
      'Application.verify': [
        /\.indexOf\(`\n`\);if\([\w$]+<4\|\|[\w$]+\[2\]!==":"/g,
        /new DataView\([\w$]+\);if\([\w$]+\.byteLength<[\w$]+\|\|[\w$]+\.getUint8\(0\)!==[\w$]+\.BinaryChunk/g,
      ],
      'Application.budget': [/\.deliveredSinceReplenish\+=1,[\w$]+\.deliveredSinceReplenish>=/g],
    },
  },
  reference: {
    url: new RegExp(String.raw`/plugins/\?\?(?:[^&]*,)?${referenceGateway}/client\.js(?:,|&|$)`),
    sites: {
      'Application.verify': [
        /if\(typeof data!==`string`\)throw new Error\(`api gateway: Remote stream WebSocket requires text messages`\)/g,
        /if\(!isRemoteEventRecord\(value\)\|\|!hasExactRemoteEventKeys\(value,\[`type`,`clientId`,`host`\]\)/g,
        /if\(!isRemoteEventRecord\(value\)\)invalidRemoteEventFrame\(\)/g,
      ],
    },
  },
};

function findSites(source, markers) {
  const offsets = [];
  for (const marker of markers) {
    const [match, duplicate] = source.matchAll(marker);
    if (!match || duplicate) return null;
    offsets.push(match.index);
  }
  return offsets;
}

export async function observeBrowserOwners(session, product) {
  const {url, sites} = owners[product];
  await session.send('Debugger.enable');
  await session.send('Profiler.enable');
  await session.send('Profiler.startPreciseCoverage', {callCount:true, detailed:true});
  const missing = Object.fromEntries(Object.keys(sites).map(category => [category, NaN]));
  let id, offsets;
  return async () => {
    const {result} = await session.send('Profiler.takePreciseCoverage');
    const [script, duplicate] = result.filter(entry => url.test(entry.url));
    if (duplicate) return missing;
    if (script && script.scriptId !== id) {
      const {scriptSource} = await session.send('Debugger.getScriptSource', {scriptId:script.scriptId}).catch(() => ({}));
      offsets = Object.entries(sites).map(([category, markers]) =>
        [category, scriptSource && findSites(scriptSource, markers)]);
      id = script.scriptId;
    }
    // V8 omits inactive scripts from subsequent deltas.
    if (!offsets) return missing;
    return Object.fromEntries(offsets.map(([category, positions]) =>
      [category, countExecutions(script?.functions ?? [], positions)]));
  };
}
