import { spawn, execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { writeFile } from 'node:fs/promises';
import { createInterface } from 'node:readline';

export async function configureReferenceWorkspace(home) {
  await writeFile(join(home, 'cordis.patch.yml'),
    '- id: workspace-controller\n  config:\n    documentsDirectory: ' + JSON.stringify(join(home, 'Documents')) + '\n');
  return join(home, 'Documents', 'deepseek-harness', 'default-workspace');
}

export function launchShell({ product, home, reference, binary, assets, environment = {} }) {
  const native = product === 'native';
  const homes = ['config', 'data', 'cache', 'state', 'tmp'].flatMap(name => [`--${name}-home`, join(home, name)]);
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    /^(PATH|PATHEXT|SYSTEMROOT|WINDIR|COMSPEC|TEMP|TMP|TMPDIR|LANG)$/i.test(key)));
  env.HOME = home;
  if (process.platform === 'win32') {
    env.USERPROFILE = home;
    env.APPDATA = join(home, 'AppData', 'Roaming');
    env.LOCALAPPDATA = join(home, 'AppData', 'Local');
  }
  if (!native) {
    env.DSH_HOME = home;
    if (process.env.NODE_PATH) env.NODE_PATH = process.env.NODE_PATH;
  }
  const command = native ? binary : process.execPath;
  const args = native ? [...homes, 'web', '--port', '0', '--no-open', '--assets', assets]
    : [join(reference, 'apps/cli/lib/bin.js'), '--profile', 'web', '--no-open', '--port', '0'];
  const started = performance.now();
  Object.assign(env, environment);
  const commandOptions = { env, cwd: home, windowsHide: true };
  if (native) execFileSync(binary, [...homes, 'config', 'init'], { ...commandOptions, stdio: ['ignore', 'ignore', 'pipe'] });
  const child = spawn(command, args, { env, cwd: home, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  const exited = new Promise(resolve => child.once('close', resolve));
  let announced = false;
  let lastDiagnostic = '';
  const ticket = new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(Error(`${product} did not print its launch link within five minutes. ${lastDiagnostic}`)), 300_000);
    const end = code => { clearTimeout(timer); reject(Error(`${product} exited (${code}) before launch. ${lastDiagnostic}`)); };
    child.once('exit', end);
    child.once('error', error => { clearTimeout(timer); reject(error); });
    for (const stream of [child.stdout, child.stderr]) {
      createInterface({ input: stream }).on('line', line => {
        const link = /(?:rsi|dsh) web: (https?:\/\/\S+)/.exec(line);
        if (!link) {
          const safe = line.replace(/https?:\/\/\S+|[a-zA-Z0-9_+=/-]{32,}/g, '[redacted]');
          lastDiagnostic = (lastDiagnostic + '\n' + safe).slice(-2048);
        }
        if (link) { announced = true; clearTimeout(timer); child.removeListener('exit', end); resolve(link[1]); }
      });
    }
  });
  async function close() {
    const cleanupErrors = [];
    try {
      if (native) {
        for (const owner of ['web', 'host']) {
          try {
            execFileSync(binary, [...homes, owner, 'stop'], { ...commandOptions, stdio: 'ignore', timeout: 30_000 });
          } catch (error) {
            if (announced) cleanupErrors.push(Error(`Could not stop the measured ${owner} (status ${error.status})`));
          }
        }
      }
    } finally {
      if (child.exitCode === null && child.signalCode === null) child.kill();
      await exited;
    }
    if (cleanupErrors.length) throw new AggregateError(cleanupErrors, 'Benchmark process shutdown failed');
  }
  return { child, ticket, homes, env, started, close, diagnostic: () => lastDiagnostic };
}
