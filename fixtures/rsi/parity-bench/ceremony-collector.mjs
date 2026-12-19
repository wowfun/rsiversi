import {execFileSync} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {once} from 'node:events';
import {readdirSync, readFileSync} from 'node:fs';
import {createServer} from 'node:net';
import {createInterface} from 'node:readline';
import {readBrowserCalls} from './browser-operations.mjs';

const categories = ['locking','fingerprinting','hashing','serialization','encoding','verification','counting','budgets'];
const excluded = ['engine locks', 'browser cache', 'hash buckets', 'structured clone', 'kernel copies',
                  'type system', 'maintained lengths', 'OS limits'];
const host = (pid, thread) => 'host:' + pid + (thread ? '/' + thread : '');

function tree(pid) {
  const pids = new Set([pid]);
  if (process.platform === 'win32') {
    const script = 'ConvertTo-Json -Compress -InputObject @(Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId)';
    const processes = JSON.parse(execFileSync('powershell', ['-NoProfile', '-NonInteractive', '-Command', script],
      {encoding:'utf8', windowsHide:true}));
    for (const parent of pids) {
      for (const child of processes) if (child.ParentProcessId === parent) pids.add(child.ProcessId);
    }
  } else {
    for (const parent of pids) {
      try {
        for (const tid of readdirSync('/proc/' + parent + '/task')) {
          const path = '/proc/' + parent + '/task/' + tid + '/children';
          for (const child of readFileSync(path, 'utf8').trim().split(/\s+/)) if (child) pids.add(Number(child));
        }
      } catch (error) {
        if (error.code !== 'ENOENT' && error.code !== 'ESRCH') throw error;
      }
    }
  }
  return pids;
}

function browserCounts(calls) {
  if (!calls || calls === 'unknown') return 'unknown';
  const sum = (...names) => names.reduce((total, name) => total + (calls[name] ?? 0), 0);
  return [
    sum('LockManager.request','LockManager.acquired','IDBDatabase.transaction'), null,
    sum('SubtleCrypto.digest'), sum('JSON.parse','JSON.stringify'),
    sum('TextEncoder.encode','TextEncoder.encodeInto','TextDecoder.decode','atob','btoa',
        'encodeURI','decodeURI','encodeURIComponent','decodeURIComponent'),
    sum('SubtleCrypto.verify'), null, null,
  ];
}

export function totals(intervals) {
  const realms = new Map();
  function add(realm, counts) {
    let values = realms.get(realm);
    if (!values) realms.set(realm, values = []);
    values.push(counts);
  }
  for (const {browser, hosts} of intervals) {
    for (const [id, counts] of Object.entries(hosts)) add(id, counts);
    for (const [page, {document, frames, workers}] of browser.entries()) {
      add('document:' + page, browserCounts(document));
      for (const [id, calls] of frames.entries()) add('frame:' + page + '/' + id, browserCounts(calls));
      for (const [id, calls] of workers.entries()) add('worker:' + page + '/' + id, browserCounts(calls));
    }
  }
  return Object.fromEntries(categories.map((category, index) => {
    let count = 0;
    const coverage = {expected_realms:[...realms.keys()], observed_realms:[], missing_realms:[],
      out_of_scope:[excluded[index]]};
    for (const [id, samples] of realms) {
      let complete = true;
      for (const sample of samples) {
        const value = sample[index];
        if (!Number.isSafeInteger(value) || value < 0) complete = false;
        else count += value;
      }
      (complete ? coverage.observed_realms : coverage.missing_realms).push(id);
    }
    return [category, {count, coverage}];
  }));
}

function nativeCollector() {
  let previous;
  return {
    launched() { previous = undefined; },
    close() {},
    hosts(service) {
      const values = {};
      try {
        const {stdout} = service.run(['host', 'parity-counters', '--reset']);
        const {status, pid, counts} = JSON.parse(stdout);
        if (status !== 'parity_counters' || !Number.isSafeInteger(pid) || !Array.isArray(counts)) throw Error();
        if (previous && pid !== previous) values[host(previous)] = 'unknown';
        previous = pid;
        values[host(pid)] = counts;
        for (const id of tree(pid)) if (id !== pid) values[host(id)] = 'unknown';
      } catch {
        values[host(previous ?? 'unavailable')] = 'unknown';
      }
      return values;
    },
  };
}

async function referenceCollector() {
  const pipe = (process.platform === 'win32' ? '\\\\.\\pipe\\' : '') + 'rsi-counters-' + randomUUID();
  const expected = new Set();
  const active = new Map();
  const pendingRegistration = new Set();
  const expect = id => {
    if (!expected.has(id)) pendingRegistration.add(id);
    expected.add(id);
  };
  let registered, root;
  const server = createServer(socket => {
    socket.unref();
    let key, pending;
    const lines = createInterface({input:socket});
    lines.on('error', () => socket.destroy());
    lines.on('line', line => {
      const data = JSON.parse(line);
      if (data.pid) {
        key = host(data.pid, data.thread);
        expected.add(key);
        pendingRegistration.delete(key);
        if (!pendingRegistration.size) registered?.();
        active.set(key, {
          socket,
          read() {
            return new Promise(resolve => {
              const timeout = setTimeout(() => socket.destroy(), 5000);
              pending = counts => {
                clearTimeout(timeout);
                resolve(counts);
                pending = undefined;
              };
              socket.write('?');
            });
          },
        });
      } else if (data.child) expect(host(data.child));
      else if (data.worker) expect(host(Number(key.slice(5).split('/')[0]), data.worker));
      else if (Array.isArray(data)) pending?.(data);
    });
    socket.on('error', () => socket.destroy());
    socket.on('close', () => {
      pending?.('unknown');
      if (active.get(key)?.socket === socket) active.delete(key);
    });
  });
  server.listen(process.platform === 'win32' ? pipe : '\0' + pipe);
  await once(server, 'listening');
  server.unref();
  return {
    environment: {
      NODE_OPTIONS:'--import=' + new URL('ceremony-preload.mjs', import.meta.url).href,
      RSI_COUNTER_PIPE:pipe,
    },
    launched(pid) {
      // A new fixture-owned launch follows the preceding explicit final barrier.
      expected.clear();
      pendingRegistration.clear();
      root = pid;
      expect(host(pid));
    },
    async hosts() {
      for (const id of tree(root)) expect(host(id));
      if (pendingRegistration.size) {
        await new Promise(resolve => {
          const timer = setTimeout(resolve, 1000);
          registered = () => { clearTimeout(timer); resolve(); };
        });
        registered = undefined;
        pendingRegistration.clear();
      }
      const values = await Promise.all([...expected].map(async id => [id, await active.get(id)?.read() ?? 'unknown']));
      return Object.fromEntries(values);
    },
    close() {
      for (const {socket} of active.values()) socket.destroy();
      expected.clear();
      active.clear();
      server.close();
    },
  };
}

export async function createCollector(product) {
  const collector = product === 'native' ? nativeCollector() : await referenceCollector();
  collector.totals = totals;
  collector.sample = async (page, service, other) => {
    const pages = other ? [page, other] : [page];
    const [hosts, browser] = await Promise.all([collector.hosts(service), Promise.all(pages.map(readBrowserCalls))]);
    return {browser, hosts};
  };
  return collector;
}
