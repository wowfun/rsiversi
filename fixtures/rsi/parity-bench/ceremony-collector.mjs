import {execFileSync} from 'node:child_process';
import {randomUUID} from 'node:crypto';
import {once} from 'node:events';
import {mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {createServer} from 'node:net';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {createInterface} from 'node:readline';
import {readBrowserCalls} from './browser-operations.mjs';

const categories = ['locking','fingerprinting','hashing','serialization','encoding','verification','counting','budgets'];
const excluded = ['engine locks', 'browser cache', 'hash buckets', 'structured clone', 'kernel copies',
                  'type system', 'maintained lengths', 'OS limits'];
const host = (pid, thread) => 'host:' + pid + (thread ? '/' + thread : '');

const sleepArray = new Int32Array(new SharedArrayBuffer(4));

function readProcCmdline(pid) {
  try {
    return readFileSync('/proc/' + pid + '/cmdline', 'utf8');
  } catch {
    return null;
  }
}

function isNodeRuntimeProcess(pid, parentPid) {
  if (process.platform === 'win32') return true;
  let cmdline = readProcCmdline(pid);
  if (cmdline === null) return false;
  if (parentPid !== undefined) {
    const parentCmdline = readProcCmdline(parentPid);
    if (parentCmdline !== null && cmdline === parentCmdline) {
      // A forked child in the middle of execve() still exposes its parent's mm/cmdline
      // until begin_new_exec replaces it (notably across WSLInterop / 9P launches).
      for (let i = 0; i < 100 && cmdline === parentCmdline; i++) {
        Atomics.wait(sleepArray, 0, 0, 5);
        cmdline = readProcCmdline(pid);
        if (cmdline === null) return false;
      }
    }
  }
  try {
    const first = cmdline.split('\0')[0] ?? '';
    if (/(?:^|\/)node(?:\.exe)?$/i.test(first)) return true;
    const environ = readFileSync('/proc/' + pid + '/environ', 'utf8');
    return environ.split('\0').includes('ELECTRON_RUN_AS_NODE=1');
  } catch {
    return false;
  }
}

function tree(pid, {nodeOnly = false} = {}) {
  const pids = new Set([pid]);
  if (process.platform === 'win32') {
    const script = 'ConvertTo-Json -Compress -InputObject @(Get-CimInstance Win32_Process | Select-Object ProcessId,ParentProcessId,Name,CommandLine)';
    const processes = JSON.parse(execFileSync('powershell', ['-NoProfile', '-NonInteractive', '-Command', script],
      {encoding:'utf8', windowsHide:true}));
    for (const parent of pids) {
      for (const child of processes) {
        if (child.ParentProcessId !== parent) continue;
        if (nodeOnly && !/^node(?:\.exe)?$/i.test(child.Name ?? '')) continue;
        pids.add(child.ProcessId);
      }
    }
  } else {
    for (const parent of pids) {
      let tids;
      try {
        tids = readdirSync('/proc/' + parent + '/task');
      } catch (error) {
        if (error.code === 'ENOENT' || error.code === 'ESRCH') continue;
        throw error;
      }
      for (const tid of tids) {
        const path = '/proc/' + parent + '/task/' + tid + '/children';
        let childrenText;
        try {
          childrenText = readFileSync(path, 'utf8');
        } catch (error) {
          if (error.code === 'ENOENT' || error.code === 'ESRCH') continue;
          throw error;
        }
        for (const child of childrenText.trim().split(/\s+/)) {
          if (!child) continue;
          const childPid = Number(child);
          if (nodeOnly && !isNodeRuntimeProcess(childPid, parent)) continue;
          pids.add(childPid);
        }
      }
    }
  }
  return pids;
}

function browserCounts(calls) {
  if (!calls || calls === 'unknown') return 'unknown';
  const sum = (...names) => names.reduce((total, name) => total + (calls[name] ?? 0), 0);
  return [
    sum('LockManager.request','LockManager.acquired','IDBDatabase.transaction'),
    sum('Application.fingerprint'),
    sum('SubtleCrypto.digest'),
    sum('JSON.parse','JSON.stringify','Response.json'),
    sum('TextEncoder.encode','TextEncoder.encodeInto','TextDecoder.decode','atob','btoa',
        'encodeURI','decodeURI','encodeURIComponent','decodeURIComponent'),
    sum('SubtleCrypto.verify','Application.verify'),
    sum('Application.count'),
    sum('Application.budget'),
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
  const spool = mkdtempSync(join(tmpdir(), 'rsi-ceremony-spool-'));
  const zeroSpoolBytes = new Uint8Array(64);
  const expected = new Set();
  const active = new Map();
  const retired = new Map();
  const pendingRegistration = new Set();
  const expect = id => {
    if (!expected.has(id)) pendingRegistration.add(id);
    expected.add(id);
  };
  function spoolPathForId(id) {
    if (!id.startsWith('host:')) return null;
    const rest = id.slice(5);
    const [pidStr, threadStr] = rest.split('/');
    return join(spool, `${pidStr}_${threadStr ?? '0'}.bin`);
  }
  function harvestSpoolFiles() {
    try {
      for (const name of readdirSync(spool)) {
        const m = /^(\d+)_(\d+)\.bin$/.exec(name);
        if (!m) continue;
        const pid = Number(m[1]);
        const tid = Number(m[2]);
        expect(host(pid, tid));
      }
    } catch {}
  }
  function retire(id, counts) {
    const previous = retired.get(id) ?? Array(8).fill(0);
    // An uncovered owner arrives as null over JSON or NaN in the binary spool.
    retired.set(id, previous.map((value, index) => {
      const next = counts[index];
      return Number.isSafeInteger(value) && Number.isSafeInteger(next) && value >= 0 && next >= 0
        ? value + next : null;
    }));
  }
  function consumeSpoolForId(id) {
    const filePath = spoolPathForId(id);
    if (!filePath) return null;
    try {
      const buf = readFileSync(filePath);
      if (buf.byteLength < 64) return null;
      const aligned = buf.buffer.slice(buf.byteOffset, buf.byteOffset + 64);
      const arr = Array.from(new Float64Array(aligned));
      try { writeFileSync(filePath, zeroSpoolBytes); } catch {}
      return arr;
    } catch {
      return null;
    }
  }
  function clearSpoolFiles(keepRootPid) {
    const keepPids = keepRootPid ? tree(keepRootPid) : new Set();
    try {
      for (const name of readdirSync(spool)) {
        const m = /^(\d+)_(\d+)\.bin$/.exec(name);
        if (m && keepPids.has(Number(m[1]))) continue;
        try { rmSync(join(spool, name), {force: true}); } catch {}
      }
    } catch {}
  }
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
              const timeout = setTimeout(() => socket.destroy(), 60000);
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
      else if (Array.isArray(data.final) && (key || data.finalPid)) {
        if (!key && data.finalPid) key = host(data.finalPid, data.thread);
        expected.add(key);
        pendingRegistration.delete(key);
        if (!pendingRegistration.size) registered?.();
        retire(key, data.final);
        consumeSpoolForId(key);
        if (pending) {
          pending(retired.get(key));
          retired.set(key, Array(8).fill(0));
        }
      } else if (Array.isArray(data)) pending?.(data);
    });
    socket.on('error', () => socket.destroy());
    socket.on('close', () => {
      const spooled = key ? consumeSpoolForId(key) : null;
      if (key && spooled) retire(key, spooled);
      if (pending) {
        const saved = key ? retired.get(key) : undefined;
        if (saved) {
          retired.set(key, Array(8).fill(0));
          pending(saved);
        } else {
          pending('unknown');
        }
      } else if (key && !retired.has(key)) {
        retired.set(key, Array(8).fill(0));
      }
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
      RSI_COUNTER_SPOOL:spool,
    },
    launched(pid) {
      // A new fixture-owned launch follows the preceding explicit final barrier.
      expected.clear();
      retired.clear();
      pendingRegistration.clear();
      clearSpoolFiles(pid);
      root = pid;
      expect(host(pid));
    },
    async hosts() {
      for (const id of tree(root, {nodeOnly: true})) expect(host(id));
      harvestSpoolFiles();
      if (pendingRegistration.size) {
        await new Promise(resolve => {
          const timer = setTimeout(resolve, 2000);
          registered = () => { clearTimeout(timer); resolve(); };
        });
        registered = undefined;
        pendingRegistration.clear();
        harvestSpoolFiles();
      }
      const values = await Promise.all([...expected].map(async id => {
        const live = active.get(id);
        if (live) {
          const counts = await live.read();
          if (counts !== 'unknown') {
            consumeSpoolForId(id);
            return [id, counts];
          }
        }
        const saved = retired.get(id) ?? consumeSpoolForId(id);
        if (saved) {
          retired.set(id, Array(8).fill(0));
          return [id, saved];
        }
        return [id, 'unknown'];
      }));
      return Object.fromEntries(values);
    },
    close() {
      for (const {socket} of active.values()) socket.destroy();
      expected.clear();
      active.clear();
      retired.clear();
      server.close();
      try { rmSync(spool, {recursive: true, force: true}); } catch {}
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
