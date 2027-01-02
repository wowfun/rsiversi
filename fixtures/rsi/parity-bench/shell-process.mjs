import { createRequire } from 'node:module';
import { spawn, execFileSync } from 'node:child_process';
import { join } from 'node:path';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createInterface } from 'node:readline';
import { constants as zlibConstants, zstdCompressSync } from 'node:zlib';

export const referenceSidebarPersistence = 'dsh.sidebar-right.v1';
export const referenceGateway = '@deepseek-ai/dsh-api-gateway';
export const referenceMarketBundle = '@deepseek-ai/dsh-experimental-plugin-market-bundle';

export async function readReferenceMarket(reference, home) {
  const yaml = createRequire(join(reference, 'packages/settings/settings/package.json'))('yaml');
  const directory = join(home, 'profiles/web');
  const patch = yaml.parse(await readFile(join(directory, 'cordis.patch.yml'), 'utf8'));
  const manifest = JSON.parse(await readFile(join(directory, 'package.json'), 'utf8'));
  const { profile } = manifest['dsh'];
  return {config:patch.find(entry => entry.id === 'plugin-market')?.config, profile};
}

export function referenceSelection(link, sessionId) {
  return {
    cookies: [],
    origins: [{
      origin: new URL(link).origin,
      localStorage: [{ name: 'dsh.sessions.current', value: JSON.stringify({ sessionId }) }],
    }],
  };
}

export async function configureReferenceWorkspace(home, options = {}) {
  const lines = [
    '- id: workspace-controller',
    '  config:',
    '    documentsDirectory: ' + JSON.stringify(join(home, 'Documents')),
  ];
  if (options.locale) {
    const preference = options.locale === 'zh-CN' ? 'zh' : options.locale;
    lines.push('- id: locale', '  config:', '    preference: ' + JSON.stringify(preference));
  }
  if (options.theme) {
    lines.push('- id: ui-theme', '  config:', '    preference: ' + JSON.stringify(options.theme));
  }
  if (options.searchLayout) lines.push(
    '- id: web-deepseek-api', '  disabled: true',
    '- id: web', '  config:', '    fetchProvider: http',
  );
  if (options.legacy) lines.push('- id: agent-preset-registry', '  config:', '    legacyEnabled: true', '    selectedDefault: standard');
  if (options.desktop) {
    lines.push('- id: remote-config', '  disabled: true');
  }
  if (options.disableTitleLlm || options.enableHistorySearch) {
    lines.push('- id: session-title-llm', '  disabled: true');
  }
  if (options.enableHistorySearch) {
    lines.push(
      '- id: session-query-sqlite',
      '  config:',
      '    path: ' + JSON.stringify(options.sessionQueryDbPath ?? join(home, 'session-query.sqlite')),
      '    openAt: "first-search"',
    );
  }
  if (options.enableSidebarBrowser) {
    lines.push('- id: ui-sidebar-browser', '  disabled: false');
  }
  await writeFile(join(home, 'cordis.patch.yml'), lines.join('\n') + '\n');
  const workspace = join(home, 'Documents', 'deepseek-harness', 'default-workspace');
  await mkdir(workspace, { recursive: true });
  return workspace;
}

function encodeReferenceProjectKey(cwd) {
  let slug = cwd.replace(/[\\/:]+/g, '-');
  let escaped = '';
  for (let i = 0; i < slug.length; i++) {
    const ch = slug[i];
    if (/[A-Za-z0-9._-]/.test(ch)) {
      escaped += ch;
    } else {
      escaped += '~' + ch.charCodeAt(0).toString(16).toUpperCase().padStart(4, '0');
    }
  }
  escaped = escaped.replace(/^-+/, '') || 'root';
  return `--${escaped.slice(0, 251)}--`;
}

function compressZstdFrame(text) {
  return zstdCompressSync(Buffer.from(text, 'utf8'), {
    params: { [zlibConstants.ZSTD_c_checksumFlag]: 1 },
  });
}

function buildReferenceAssistantStream(content, finishKind, baseTime, usage) {
  const stream = [];
  let t = baseTime;
  content.forEach((block, index) => {
    stream.push({ type: 'chunk', time: t++, chunk: { type: 'block-start', index, blockType: block.type } });
    if (block.type === 'text' || block.type === 'reasoning') {
      if (block.text.length > 0) {
        stream.push({
          type: block.type === 'text' ? 'text-chunks' : 'reasoning-chunks',
          time0: t++,
          index,
          dt: [],
          texts: [block.text],
        });
      }
    } else if (block.type === 'tool-call') {
      stream.push({
        type: 'tool-call-chunks',
        time0: t++,
        index,
        dt: [],
        id: block.id,
        name: block.name,
        args: [block.arguments],
      });
    }
    stream.push({ type: 'chunk', time: t++, chunk: { type: 'block-end', index, block } });
  });
  stream.push({ type: 'chunk', time: t++, chunk: { type: 'usage', usage } });
  stream.push({ type: 'chunk', time: t++, chunk: { type: 'finish', reason: { kind: finishKind } } });
  return stream;
}

export function seedReferenceCorpus(home, { cwd, sessions, writeProjectionCache = true }) {
  mkdirSync(cwd, { recursive: true });
  const realCwd = realpathSync(cwd);
  const projectDir = join(home, 'sessions', encodeReferenceProjectKey(realCwd));
  mkdirSync(projectDir, { recursive: true });
  const projCacheDir = join(home, 'storages', 'session_projcache', 'sessions');
  if (writeProjectionCache) mkdirSync(projCacheDir, { recursive: true });

  for (const session of sessions) {
    const createdAt = session.createdAt;
    const header = {
      type: 'session',
      version: 4,
      id: session.id,
      agentPreset: session.agentPreset,
      createdAt,
      cwd: realCwd,
      isSeeded: false,
      delegationDepth: 0,
    };
    const eventLines = [];
    let seq = 0;
    let clock = createdAt + 1;
    let lastPromptAt = createdAt + 1;
    const turns = session.turns || [];
    for (let idx = 0; idx < turns.length; idx++) {
      const turnNum = idx + 1;
      const turn = turns[idx];
      const baseTime = turn.time ?? (createdAt + idx * 100 + 1);
      clock = Math.max(clock + 1, baseTime);
      eventLines.push(JSON.stringify({ seq: seq++, time: clock++, type: 'turn/start', data: { turn: turnNum } }));
      eventLines.push(JSON.stringify({ seq: seq++, time: clock++, type: 'step/start', data: { turn: turnNum, step: 1 } }));
      const userSeq = seq++;
      lastPromptAt = clock;
      eventLines.push(JSON.stringify({
        seq: userSeq,
        time: clock++,
        type: 'user/message',
        surfaceOp: 'append',
        data: {
          id: `u-${session.id}-${turnNum}`,
          role: 'user',
          content: [{ type: 'text', text: turn.prompt }],
          source: { kind: 'user' },
        },
      }));
      if (turnNum === 1 && session.title) {
        eventLines.push(JSON.stringify({
          seq: seq++,
          time: clock++,
          type: 'session/title',
          data: { title: session.title, messageSeqs: [userSeq], source: { kind: 'fallback' } },
        }));
      }
      if (turn.toolName) {
        const callId = `call-${turnNum}-1`;
        const step1Seq = seq++;
        const step1Content = [];
        if (turn.stepReasoning) step1Content.push({ type: 'reasoning', text: turn.stepReasoning });
        step1Content.push({ type: 'tool-call', id: callId, name: turn.toolName, arguments: turn.toolArgs ?? '{}' });
        const step1Time = clock;
        const step1Stream = buildReferenceAssistantStream(step1Content, 'tool-calls', step1Time, { inputTokens: 120, outputTokens: 80 });
        clock += step1Stream.length + 1;
        eventLines.push(JSON.stringify({
          seq: step1Seq,
          time: step1Time,
          type: 'assistant/message',
          surfaceOp: 'append',
          data: {
            turn: turnNum,
            step: 1,
            message: {
              id: `a-${session.id}-${turnNum}-1`,
              role: 'assistant',
              content: step1Content,
              source: { kind: 'model', provider: 'deepseek-official', model: 'deepseek-reasoner' },
            },
            stream: step1Stream,
          },
        }));
        const callSeq = seq++;
        eventLines.push(JSON.stringify({
          seq: callSeq,
          time: clock++,
          type: 'tool/call',
          data: { turn: turnNum, step: 1, callId, name: turn.toolName, arguments: turn.toolArgs ?? '{}' },
        }));
        eventLines.push(JSON.stringify({
          seq: seq++,
          time: clock++,
          type: 'tool/result',
          surfaceOp: 'append',
          sourceEventSeqs: [callSeq],
          data: {
            turn: turnNum,
            step: 1,
            message: {
              id: `tr-${session.id}-${turnNum}-1`,
              role: 'tool',
              toolCallId: callId,
              isError: false,
              source: { kind: 'tool', callId },
              content: [{ type: 'text', text: turn.toolOutput ?? 'ok' }],
            },
          },
        }));
        eventLines.push(JSON.stringify({ seq: seq++, time: clock++, type: 'step/end', data: { turn: turnNum, step: 1 } }));
        eventLines.push(JSON.stringify({ seq: seq++, time: clock++, type: 'step/start', data: { turn: turnNum, step: 2 } }));
        const step2Content = [];
        if (turn.reasoning) step2Content.push({ type: 'reasoning', text: turn.reasoning });
        step2Content.push({ type: 'text', text: turn.reply });
        const step2Time = clock;
        const step2Stream = buildReferenceAssistantStream(step2Content, 'stop', step2Time, { inputTokens: 200, outputTokens: 300 });
        clock += step2Stream.length + 1;
        eventLines.push(JSON.stringify({
          seq: seq++,
          time: step2Time,
          type: 'assistant/message',
          surfaceOp: 'append',
          data: {
            turn: turnNum,
            step: 2,
            message: {
              id: `a-${session.id}-${turnNum}-2`,
              role: 'assistant',
              content: step2Content,
              source: { kind: 'model', provider: 'deepseek-official', model: 'deepseek-reasoner' },
            },
            stream: step2Stream,
          },
        }));
        eventLines.push(JSON.stringify({ seq: seq++, time: clock++, type: 'step/end', data: { turn: turnNum, step: 2 } }));
      } else {
        const content = [];
        if (turn.reasoning) content.push({ type: 'reasoning', text: turn.reasoning });
        content.push({ type: 'text', text: turn.reply });
        const stepTime = clock;
        const stepStream = buildReferenceAssistantStream(content, 'stop', stepTime, { inputTokens: 60, outputTokens: 120 });
        clock += stepStream.length + 1;
        eventLines.push(JSON.stringify({
          seq: seq++,
          time: stepTime,
          type: 'assistant/message',
          surfaceOp: 'append',
          data: {
            turn: turnNum,
            step: 1,
            message: {
              id: `a-${session.id}-${turnNum}-1`,
              role: 'assistant',
              content,
              source: { kind: 'model', provider: 'deepseek-official', model: 'deepseek-chat' },
            },
            stream: stepStream,
          },
        }));
        eventLines.push(JSON.stringify({ seq: seq++, time: clock++, type: 'step/end', data: { turn: turnNum, step: 1 } }));
      }
      eventLines.push(JSON.stringify({
        seq: seq++,
        time: clock++,
        type: 'turn/end',
        data: { turn: turnNum, reason: { kind: 'completed' } },
      }));
    }

    const sessionDir = join(projectDir, session.id);
    mkdirSync(sessionDir, { recursive: true });
    const frame0 = compressZstdFrame(JSON.stringify(header) + '\n');
    const frames = eventLines.length > 0
      ? [frame0, compressZstdFrame(eventLines.join('\n') + '\n')]
      : [frame0];
    writeFileSync(join(sessionDir, 'session.v4.jsonl.zstd'), Buffer.concat(frames));

    if (writeProjectionCache) {
      const lastSeq = Math.max(0, seq - 1);
      const updatedAt = session.updatedAt ?? lastPromptAt;
      const cacheObj = {
        version: 7,
        record: {
          identity: {
            formatVersion: 4,
            createdAt,
            cwd: realCwd,
            isSeeded: false,
            inheritedEventCount: 0,
          },
          rows: {
            sessionListMetadata: {
              ver: 1,
              seq: lastSeq,
              val: { blank: false, lastPromptAt: updatedAt },
            },
            title: {
              ver: 1,
              seq: lastSeq,
              val: session.title ?? session.id,
            },
          },
        },
      };
      writeFileSync(join(projCacheDir, `${session.id}.json`), JSON.stringify(cacheObj));
    }
  }
  return realCwd;
}

function isolate(env, home, product) {
  env.HOME = home;
  if (process.platform === 'win32') {
    env.USERPROFILE = home;
    env.APPDATA = join(home, 'AppData', 'Roaming');
    env.LOCALAPPDATA = join(home, 'AppData', 'Local');
  }
  if (product === 'native') {
    env.RSI_PERSONAL_HOME = home;
    env.XDG_CONFIG_HOME = join(home, 'config');
  } else {
    env['DSH_HOME'] = home;
    env['DSH_TELEMETRY_DISABLED'] = '1';
  }
}

export function launchShell({ product, home, reference, binary, assets, environment = {}, collector }) {
  const native = product === 'native';
  const homes = ['data', 'cache', 'state', 'tmp'].flatMap(name => [`--${name}-home`, join(home, name)]);
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    /^(PATH|PATHEXT|SYSTEMROOT|WINDIR|COMSPEC|TEMP|TMP|TMPDIR|LANG)$/i.test(key)));
  if (!native && process.env.NODE_PATH) env.NODE_PATH = process.env.NODE_PATH;
  Object.assign(env, environment, collector?.environment);
  isolate(env, home, product);
  const command = native ? binary : process.execPath;
  const args = native ? [...homes, 'web', '--port', '0', '--no-open', '--assets', assets]
    : [join(reference, 'apps/cli/lib/bin.js'), '--profile', 'web', '--no-open', '--port', '0'];
  const started = performance.now();
  const commandOptions = { env, cwd: home, windowsHide: true };
  const child = spawn(command, args, { ...commandOptions, stdio: ['ignore', 'pipe', 'pipe'] });
  collector?.launched(child.pid);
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
        const link = new RegExp('(?:rsi|dsh) web: (https?://\\S+)').exec(line);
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

export async function closeReferenceDesktop(app) {
  if (!app) return;
  try {
    await app.evaluate(({dialog}, prompts) => {
      const show = dialog.showMessageBox;
      dialog.showMessageBox = function (...args) {
        const box = args.at(-1);
        if (box.buttons?.length === 2 &&
            prompts.some(([title, quit, cancel]) =>
              box.message === title && box.buttons[0] === quit && box.buttons[1] === cancel)) {
          return Promise.resolve({response:0, checkboxChecked:false});
        }
        return show.apply(this, args);
      };
    }, [
      ['Quit DeepSeek Harness?', 'Quit', 'Cancel'],
      ['退出 DeepSeek Harness？', '退出', '取消'],
    ]);
  } finally {
    await app.close();
  }
}

export function referenceDesktopLaunch(reference, home, profile, locale) {
  const app = join(reference, 'apps', 'desktop');
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) =>
    /^(PATH|PATHEXT|SYSTEMROOT|WINDIR|COMSPEC|TEMP|TMP|TMPDIR|LANG|LC_ALL|DISPLAY|XAUTHORITY|DBUS_SESSION_BUS_ADDRESS|XDG_RUNTIME_DIR)$/i.test(key)));
  isolate(env, home, 'reference');
  Object.assign(env, {'DSH_DESKTOP_USER_DATA_DIR':profile, 'DSH_DESKTOP_OPEN_DEVTOOLS':'0',
    'DSH_DESKTOP_PRIMARY_RUNTIME_DIR':join(app,'.desktop-build','targets',
      process.platform === 'win32' ? 'win-x64' : 'linux-x64', 'runtime','primary-runtime')});
  return {
    options: {executablePath:createRequire(join(app,'package.json'))('electron'), cwd:app,
      args:[
        '--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]',
        '--user-data-dir=' + profile, '--lang=' + locale, app,
      ], env, chromiumSandbox:true, timeout:120000},
    hostEntry:'/dsh-desktop-host/lib/index.js',
  };
}
