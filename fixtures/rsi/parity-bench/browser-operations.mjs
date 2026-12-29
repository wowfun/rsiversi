import {observeBrowserOwners} from './ceremony-browser-owners.mjs';

function instrumentBrowserOperations() {
  // Blob workers bypass the network. Keep URL-backed workers at their real origin.
  if (typeof Worker === 'function') {
    const blobs = new Map();
    const create = URL.createObjectURL.bind(URL);
    const revoke = URL.revokeObjectURL.bind(URL);
    URL.createObjectURL = blob => {
      const url = create(blob);
      if (blob instanceof Blob) blobs.set(url, blob);
      return url;
    };
    URL.revokeObjectURL = url => {
      blobs.delete(String(url));
      revoke(url);
    };
    globalThis.Worker = new Proxy(Worker, {
      construct(ctor, args, target) {
        const source = blobs.get(String(args[0]));
        if (!source) return Reflect.construct(ctor, args, target);
        const url = create(new Blob(['(' + instrumentBrowserOperations + ')();\n', source], {type:source.type}));
        args[0] = url;
        try { return Reflect.construct(ctor, args, target); }
        finally { revoke(url); }
      },
    });
  }
  const calls = {};
  function count(owner, method, name = method, observe) {
    const original = owner?.[method];
    if (typeof original !== 'function') {
      calls[name] = null;
      return;
    }
    calls[name] = 0;
    owner[method] = function (...args) {
      calls[name]++;
      observe?.(args);
      return Reflect.apply(original, this, args);
    };
  }
  count(JSON, 'parse', 'JSON.parse');
  count(JSON, 'stringify', 'JSON.stringify');
  count(TextEncoder.prototype, 'encode', 'TextEncoder.encode');
  count(TextEncoder.prototype, 'encodeInto', 'TextEncoder.encodeInto');
  count(TextDecoder.prototype, 'decode', 'TextDecoder.decode');
  for (const name of ['atob', 'btoa', 'encodeURI', 'decodeURI', 'encodeURIComponent', 'decodeURIComponent']) {
    count(globalThis, name);
  }

  const text = JSON.parse(JSON.stringify('界'));
  const encoder = new TextEncoder();
  const bytes = encoder.encode(text);
  encoder.encodeInto?.(text, bytes);
  new TextDecoder().decode(bytes);
  decodeURI(encodeURI(text));
  decodeURIComponent(encodeURIComponent(text));
  atob(btoa('x'));
  for (const name of Object.keys(calls)) {
    if (calls[name] === null) continue;
    if (calls[name] !== 1) throw Error('Browser probe calibration failed for ' + name);
    calls[name] = 0;
  }

  count(globalThis.Response?.prototype, 'json', 'Response.json');
  const subtle = globalThis.SubtleCrypto?.prototype;
  count(subtle, 'digest', 'SubtleCrypto.digest', ([, input]) => {
    calls['SubtleCrypto.digestBytes'] += input?.byteLength ?? 0;
  });
  calls['SubtleCrypto.digestBytes'] = calls['SubtleCrypto.digest'];
  count(subtle, 'verify', 'SubtleCrypto.verify');
  count(globalThis.LockManager?.prototype, 'request', 'LockManager.request', args => {
    const callback = args.at(-1);
    if (typeof callback !== 'function') return;
    args[args.length - 1] = function (lock) {
      if (lock) calls['LockManager.acquired']++;
      return Reflect.apply(callback, this, [lock]);
    };
  });
  calls['LockManager.acquired'] = calls['LockManager.request'];
  count(globalThis.Storage?.prototype, 'setItem', 'Storage.setItem');
  count(globalThis.IDBFactory?.prototype, 'open', 'IDBFactory.open');
  count(globalThis.IDBDatabase?.prototype, 'transaction', 'IDBDatabase.transaction');
  count(WebSocket.prototype, 'send', 'WebSocket.send');
  count(globalThis, 'fetch');
  for (const appCounter of ['Application.fingerprint', 'Application.verify', 'Application.count', 'Application.budget']) {
    calls[appCounter] = 0;
  }
  Object.defineProperty(globalThis, '__rsiBenchmarkReadCalls', {value() {
    const interval = {...calls};
    for (const key of Object.keys(calls)) if (calls[key] !== null) calls[key] = 0;
    return interval;
  }});
}

const observations = new WeakMap();

export async function observeBrowserOperations(page, product, workerScript) {
  const session = (product || workerScript) && await page.context().newCDPSession(page);
  const state = {frames:0, workers:0};
  if (product) state.owners = await observeBrowserOwners(session, product);
  observations.set(page, state);
  await page.addInitScript(instrumentBrowserOperations);
  // Let Chromium make the authenticated request. Only the operation pass sees this probe.
  if (workerScript) {
    session.on('Fetch.requestPaused', async ({requestId,responseStatusCode,responseHeaders}) => {
      if (responseStatusCode !== 200) return session.send('Fetch.continueRequest',{requestId});
      const result = await session.send('Fetch.getResponseBody',{requestId});
      const source = result.base64Encoded ? Buffer.from(result.body,'base64').toString() : result.body;
      const offset = /^\s*["']use strict["'];/.exec(source)?.[0].length ?? 0;
      const body = source.slice(0,offset) + '\n(' + instrumentBrowserOperations + ')();\n' + source.slice(offset);
      await session.send('Fetch.fulfillRequest',{
        requestId, responseCode:responseStatusCode,
        responseHeaders:responseHeaders.filter(({name})=>!/^content-(length|encoding)$/i.test(name)),
        body:Buffer.from(body).toString('base64'),
      });
    });
    await session.send('Fetch.enable',{patterns:[{urlPattern:workerScript,requestStage:'Response'}]});
  }
  page.on('framedetached', () => state.frames++);
  page.on('worker', worker => worker.once('close', () => state.workers++));
}

export async function readBrowserCalls(page) {
  const main = page.mainFrame();
  const sample = realm => realm.evaluate(() => globalThis.__rsiBenchmarkReadCalls());
  const state = observations.get(page);
  const children = (kind, realms) => {
    const calls = realms.map(realm => sample(realm).catch(() => 'unknown'));
    for (let i = 0; i < state[kind]; i++) calls.push('unknown');
    state[kind] = 0;
    return Promise.all(calls);
  };
  const [document, frames, workers, owners] = await Promise.all([
    sample(main),
    children('frames', page.frames().filter(frame => frame !== main)),
    children('workers', page.workers()),
    state.owners?.(),
  ]);
  Object.assign(document, owners);
  return {document, frames, workers};
}

export async function startCollector(product) {
  const {createCollector} = await import('./ceremony-collector.mjs');
  return createCollector(product);
}
