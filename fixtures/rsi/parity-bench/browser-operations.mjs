/** Installed in the measured document before its application scripts run. */
export function instrumentBrowserOperations(includeTransportCalls = false) {
  if (window !== window.top) return;
  const calls = {};
  function count(owner, method, name) {
    const original = owner?.[method];
    if (typeof original !== 'function') {
      calls[name] = null;
      return;
    }
    calls[name] = 0;
    owner[method] = function (...args) {
      calls[name]++;
      return Reflect.apply(original, this, args);
    };
  }
  count(JSON, 'parse', 'JSON.parse');
  count(JSON, 'stringify', 'JSON.stringify');
  count(TextEncoder.prototype, 'encode', 'TextEncoder.encode');
  count(TextEncoder.prototype, 'encodeInto', 'TextEncoder.encodeInto');
  count(TextDecoder.prototype, 'decode', 'TextDecoder.decode');
  count(globalThis.SubtleCrypto?.prototype, 'digest', 'SubtleCrypto.digest');
  count(globalThis.LockManager?.prototype, 'request', 'LockManager.request');
  count(Storage.prototype, 'setItem', 'Storage.setItem');
  count(globalThis.IDBFactory?.prototype, 'open', 'IDBFactory.open');
  count(WebSocket.prototype, 'send', 'WebSocket.send');
  if (includeTransportCalls) {
    count(globalThis, 'atob', 'atob');
    count(globalThis, 'btoa', 'btoa');
    count(globalThis, 'fetch', 'fetch');
  }
  Object.defineProperty(window, '__rsiBenchmarkReadCalls', {value() {
    const interval = {...calls};
    for (const key of Object.keys(calls)) if (calls[key] !== null) calls[key] = 0;
    return interval;
  }});
}

/** Read and reset the current top-document interval. */
export function readBrowserCalls(page) {
  return page.evaluate(() => window.__rsiBenchmarkReadCalls());
}
