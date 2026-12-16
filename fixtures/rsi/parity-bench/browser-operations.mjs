function instrumentBrowserOperations() {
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
  count(WebSocket.prototype, 'send', 'WebSocket.send');
  count(globalThis, 'fetch');
  Object.defineProperty(globalThis, '__rsiBenchmarkReadCalls', {value() {
    const interval = {...calls};
    for (const key of Object.keys(calls)) if (calls[key] !== null) calls[key] = 0;
    return interval;
  }});
}

const retired = new WeakMap();

export async function observeBrowserOperations(page) {
  const missed = {frames: 0, workers: 0};
  retired.set(page, missed);
  await page.addInitScript(instrumentBrowserOperations);
  page.on('framedetached', () => missed.frames++);
  page.on('worker', worker => {
    worker.once('close', () => missed.workers++);
    // Workers can close before evaluation. An absent probe reads as unknown.
    worker.evaluate(instrumentBrowserOperations).catch(() => {});
  });
}

export async function readBrowserCalls(page) {
  const main = page.mainFrame();
  const sample = realm => realm.evaluate(() => globalThis.__rsiBenchmarkReadCalls());
  const missed = retired.get(page);
  const children = (kind, realms) => {
    const calls = realms.map(realm => sample(realm).catch(() => 'unknown'));
    for (let i = 0; i < missed[kind]; i++) calls.push('unknown');
    missed[kind] = 0;
    return Promise.all(calls);
  };
  const [document, frames, workers] = await Promise.all([
    sample(main),
    children('frames', page.frames().filter(frame => frame !== main)),
    children('workers', page.workers()),
  ]);
  return {document, frames, workers};
}
