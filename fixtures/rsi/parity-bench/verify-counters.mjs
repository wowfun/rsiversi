import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {mkdtemp, rm} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import {dirname, join, resolve} from 'node:path';
import {launchShell} from './shell-process.mjs';

const [ordinary, binary, assets] = process.argv.slice(2).map(value => resolve(value));
assert(ordinary && binary && assets, 'Pass ordinary executable, instrumented executable and Web assets');
function exchange(executable, features) {
  const test = spawnSync('cargo', [
    'test', '--release', '--locked', '--target-dir', dirname(dirname(executable)),
    '-p', 'rsi-agent-store-sqlite', '--lib', ...features, 'parity_observer_equivalence', '--', '--nocapture',
  ], {encoding:'utf8', stdio:['ignore','pipe','inherit']});
  assert.equal(test.status, 0, 'release exchange');
  const result = /^parity-bytes ((?:[0-9a-f]+ ){3}[0-9a-f]+)$/m.exec(test.stdout);
  assert(result, 'missing persisted record, response and ordered Mux frames');
  return result[1].split(' ');
}
const bytes = exchange(ordinary, []);
assert.deepEqual(exchange(binary, ['--features', 'parity-counters']), bytes);
console.log(JSON.stringify({identical_bytes:bytes.map(hex => hex.length / 2)}));
const home = await mkdtemp(join(tmpdir(), 'rsi-probe-'));
const shell = launchShell({product:'native', home, binary, assets});
try {
  await shell.ticket;
  const query = (executable, reset) => spawnSync(executable,
    [...shell.homes, 'host', 'parity-counters', ...(reset ? ['--reset'] : [])],
    {env:shell.env, cwd:home, encoding:'utf8', windowsHide:true, timeout:15000});
  const rejected = query(ordinary, false);
  assert.notEqual(rejected.status, 0);
  assert.match(rejected.stderr, /unknown Host command/);
  function read(reset) {
    const reply = query(binary, reset);
    assert.equal(reply.status, 0, 'query exited with status ' + reply.status);
    const {status, counts} = JSON.parse(reply.stdout);
    assert.equal(status, 'parity_counters');
    return counts;
  }
  const startup = read(true);
  const quiet = [read(false), read(true), read(true)];
  console.log(JSON.stringify({startup, quiet, ordinary_rejected:true}));
  assert(startup.some(count => count > 0), 'must observe application work');
  for (const sample of quiet) assert.deepEqual(sample, Array(8).fill(0));
} finally {
  await shell.close();
  await rm(home, {recursive:true, force:true});
}
