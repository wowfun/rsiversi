import assert from 'node:assert/strict';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { startService } from '../web-product/service.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import {
  chooseConversationAction,
  connectWithLocalLaunch,
  launchBrowserOptions,
  protocols,
  registerWorkspace,
  rsiApi,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { fillReferenceSeed } from './idle-workbench.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';
import { instrumentBrowserOperations } from './browser-operations.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const ceremonyOnly = process.argv.includes('--ceremony');
const captureScreenshots = process.argv.includes('--screenshots');

const ONE_MIB = 1024 * 1024;
const FIVE_MIB = 5 * 1024 * 1024;
const WARMUP = 1;
const SAMPLES = 5;

const TAIL_TEMPLATE =
  '\x1b[2J\x1b[H' +
  '\x1b[1;32mPTY BENCHMARK MATRIX\x1b[0m\r\n' +
  '\x1b[36m中文宽字符对齐:\x1b[0m 界界界 OK\r\n' +
  '\x1b[33mSGR Bold/Dim/Inv:\x1b[0m \x1b[1mB\x1b[22m \x1b[7mI\x1b[27m\r\n' +
  '\x1b[4;1HRow 04: alpha=1234\x1b[K\r\n' +
  '\x1b[5;1HRow 05: beta=5678\x1b[K\r\n' +
  '\x1b[6;1HRow 06: 终端渲染测试\x1b[K\r\n' +
  '\x1b[7;1HRow 07: CSI-CUP-CHECK\x1b[K\r\n' +
  '\x1b[8;1HRow 08: UTF8-界-测试\x1b[K\r\n' +
  '\x1b[9;1HRow 09: status=ready\x1b[K\r\n' +
  '\x1b[10;1HRow 10: marker={tag}\x1b[K\r\n' +
  '\x1b[11;1HBENCH_DONE_{tag} 界\x1b[K';

const TAIL_BYTES = Buffer.byteLength(TAIL_TEMPLATE.replaceAll('{tag}', '1M_00'), 'utf8');

function buildExactBody(totalBytes) {
  const target = totalBytes - TAIL_BYTES;
  assert(target > 1024, 'payload target too small');
  const unit = Buffer.from(
    '\x1b[32mLOG\x1b[0m \x1b[1m中文\x1b[0m seq=0123456789 界\r\n' +
    '\x1b]0;bench-title\x07\x1b[34mOUT\x1b[0m line=abcdef012345 ok\r\n',
    'utf8',
  );
  const out = Buffer.alloc(target, 0x20);
  let off = 0;
  while (off + unit.length + 2 <= target) {
    unit.copy(out, off);
    off += unit.length;
  }
  const rem = target - off;
  if (rem >= 2) {
    out[target - 2] = 0x0d;
    out[target - 1] = 0x0a;
  }
  return out;
}

const PTY_DRIVER_PY = `import json, os, sys, time
if sys.platform == "win32":
    import msvcrt
    msvcrt.setmode(sys.stdout.fileno(), os.O_BINARY)
base = os.path.dirname(os.path.abspath(__file__))
payloads = {
    "1m": open(os.path.join(base, "payload-1m.bin"), "rb").read(),
    "5m": open(os.path.join(base, "payload-5m.bin"), "rb").read(),
}
tail_tpl = ${JSON.stringify(TAIL_TEMPLATE)}
out = sys.stdout.buffer
timings = []
out.write(b"\\x1b[2J\\x1b[HPTY_DRIVER_READY\\r\\n")
out.flush()
for raw in sys.stdin:
    line = raw.strip()
    if line == "quit":
        with open(os.path.join(base, "driver-timings.json"), "w", encoding="utf-8") as handle:
            handle.write(json.dumps(timings))
        break
    if ":" not in line:
        continue
    mode, tag = line.split(":", 1)
    body = payloads.get(mode)
    if body is None:
        continue
    tail = tail_tpl.replace("{tag}", tag).encode("utf-8")
    t0 = time.perf_counter()
    out.write(body)
    out.write(tail)
    out.flush()
    timings.append({"mode": mode, "tag": tag, "write_ms": (time.perf_counter() - t0) * 1000.0})
`;

const PTY_DRIVER_MJS = `import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { performance } from 'node:perf_hooks';
import { createInterface } from 'node:readline';
import { fileURLToPath } from 'node:url';
const base = dirname(fileURLToPath(import.meta.url));
const payloads = {
  '1m': readFileSync(join(base, 'payload-1m.bin')),
  '5m': readFileSync(join(base, 'payload-5m.bin')),
};
const tailTpl = ${JSON.stringify(TAIL_TEMPLATE)};
const timings = [];
process.stdout.write('\\x1b[2J\\x1b[HPTY_DRIVER_READY\\r\\n');
const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', raw => {
  const line = raw.trim();
  if (line === 'quit') {
    writeFileSync(join(base, 'driver-timings.json'), JSON.stringify(timings), 'utf8');
    rl.close();
    process.exit(0);
  }
  const sep = line.indexOf(':');
  if (sep < 0) return;
  const mode = line.slice(0, sep);
  const tag = line.slice(sep + 1);
  const body = payloads[mode];
  if (!body) return;
  const tail = Buffer.from(tailTpl.replaceAll('{tag}', tag), 'utf8');
  const t0 = performance.now();
  process.stdout.write(body);
  process.stdout.write(tail);
  timings.push({ mode, tag, write_ms: performance.now() - t0 });
});
`;

async function readDriverWriteTimings(workspace) {
  const path = join(workspace, 'driver-timings.json');
  const deadline = Date.now() + 2_500;
  while (Date.now() < deadline) {
    try {
      const parsed = JSON.parse(await readFile(path, 'utf8'));
      if (Array.isArray(parsed)) {
        const timed = parsed.filter(
          entry =>
            entry &&
            typeof entry.tag === 'string' &&
            !entry.tag.endsWith('_00') &&
            typeof entry.write_ms === 'number' &&
            Number.isFinite(entry.write_ms),
        );
        return {
          driver_write_1mib_ms: timed.filter(entry => entry.mode === '1m').map(entry => entry.write_ms),
          driver_write_5mib_ms: timed.filter(entry => entry.mode === '5m').map(entry => entry.write_ms),
        };
      }
    } catch {
      // Driver may still be flushing driver-timings.json after quit.
    }
    await new Promise(resolve => setTimeout(resolve, 25));
  }
  return { driver_write_1mib_ms: [], driver_write_5mib_ms: [] };
}

async function stageWorkspaceFixtures(workspace) {
  await mkdir(workspace, { recursive: true });
  await writeFile(join(workspace, 'payload-1m.bin'), buildExactBody(ONE_MIB));
  await writeFile(join(workspace, 'payload-5m.bin'), buildExactBody(FIVE_MIB));
  await writeFile(join(workspace, 'pty-driver.py'), PTY_DRIVER_PY, 'utf8');
  await writeFile(join(workspace, 'pty-driver.mjs'), PTY_DRIVER_MJS, 'utf8');
}

function instrumentExtraCeremony() {
  if (window !== window.top) return;
  const extra = { atob: 0, btoa: 0, sha256: 0 };
  const origAtob = globalThis.atob;
  if (typeof origAtob === 'function') {
    globalThis.atob = function (...args) { extra.atob++; return origAtob.apply(this, args); };
  }
  const origBtoa = globalThis.btoa;
  if (typeof origBtoa === 'function') {
    globalThis.btoa = function (...args) { extra.btoa++; return origBtoa.apply(this, args); };
  }
  Object.defineProperty(window, '__rsiBenchmarkExtraCeremony', {
    value() {
      const snap = { ...extra };
      extra.atob = 0;
      extra.btoa = 0;
      return snap;
    },
  });
}

function readTerminalLinesInPage(isNative) {
  const selector = isNative ? '.rsi-terminal-view .rsi-term-row' : '.xterm-rows > div';
  const rows = Array.from(document.querySelectorAll(selector));
  const lines = rows.map(row => (row.textContent || '').replaceAll('\u00a0', ' ').replace(/\s+$/, ''));
  while (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
  return lines;
}

async function waitForTerminalText(page, isNative, needle, timeoutMs = 45_000) {
  try {
    await page.waitForFunction(
      ({ nativeFlag, target }) => {
        const sel = nativeFlag ? '.rsi-terminal-view' : '.xterm-rows';
        const el = document.querySelector(sel);
        if (!el) return false;
        return (el.textContent || '').replaceAll('\u00a0', ' ').includes(target);
      },
      { nativeFlag: isNative, target: needle },
      { timeout: timeoutMs },
    );
  } catch (error) {
    const screen = await page.evaluate(readTerminalLinesInPage, isNative).catch(() => []);
    throw new Error(`Timed out waiting for "${needle}". Screen: ${JSON.stringify(screen.slice(0, 12))}`, { cause: error });
  }
}

function driverLaunchCommand(workspace, isNative) {
  if (process.platform === 'win32') {
    if (isNative) {
      return `& "${process.execPath}" "pty-driver.mjs"`;
    }
    const comspec = (process.env.ComSpec || process.env.COMSPEC || '').toLowerCase();
    if (comspec.endsWith('powershell.exe') || comspec.endsWith('pwsh.exe')) {
      return `& "${process.execPath}" "${join(workspace, 'pty-driver.mjs')}"`;
    }
    return `"${process.execPath}" "${join(workspace, 'pty-driver.mjs')}"`;
  }
  const script = isNative ? 'pty-driver.py' : join(workspace, 'pty-driver.py');
  return `/usr/bin/python3 "${script}"`;
}

async function prepareTerminalLine(page, isNative, line) {
  if (isNative) {
    const input = page.locator('input[name="terminal-command"]');
    await input.fill(line);
  } else {
    const textarea = page.locator('[data-sidebar-terminal] textarea').first();
    await textarea.focus();
    await textarea.pressSequentially(line);
  }
}

async function submitPreparedTerminalLine(page, isNative) {
  if (isNative) {
    await page.locator('.rsi-terminal-form button[type="submit"]').click();
  } else {
    await page.keyboard.press('Enter');
  }
}

async function sendTerminalLine(page, isNative, line) {
  await prepareTerminalLine(page, isNative, line);
  await submitPreparedTerminalLine(page, isNative);
}

async function measureBurst(page, isNative, mode, tag) {
  const sentinel = `BENCH_DONE_${tag} 界`;
  await prepareTerminalLine(page, isNative, `${mode}:${tag}`);
  await page.evaluate(
    ({ nativeFlag, target }) => {
      const sel = nativeFlag ? '.rsi-terminal-view' : '.xterm-rows';
      window.__termBurstDone = new Promise((resolve, reject) => {
        const container = document.querySelector(sel);
        if (!container) {
          reject(new Error('Terminal viewport container missing'));
          return;
        }
        const evalStart = performance.now();
        let start = evalStart;
        let started = false;
        let finished = false;
        const onSubmit = () => {
          if (!started) {
            started = true;
            start = performance.now();
          }
        };
        const onEnter = ev => {
          if (!started && ev.key === 'Enter') {
            started = true;
            start = performance.now();
          }
        };
        const form = nativeFlag ? document.querySelector('.rsi-terminal-form') : null;
        if (nativeFlag && form) {
          form.addEventListener('submit', onSubmit, { capture: true, once: true });
        } else if (!nativeFlag) {
          document.addEventListener('keydown', onEnter, { capture: true });
        }
        const cleanup = () => {
          if (nativeFlag && form) {
            form.removeEventListener('submit', onSubmit, { capture: true });
          } else if (!nativeFlag) {
            document.removeEventListener('keydown', onEnter, { capture: true });
          }
        };
        const check = () => {
          if (finished) return;
          const rows = nativeFlag ? container.firstElementChild?.children : container.children;
          const probeNode = rows && rows.length > 10 ? rows[10] : container;
          const text = (probeNode.textContent || '').replaceAll('\u00a0', ' ');
          if (text.includes(target)) {
            finished = true;
            observer.disconnect();
            cleanup();
            clearTimeout(timer);
            resolve(Math.max(0, performance.now() - start));
          }
        };
        const observer = new MutationObserver(check);
        observer.observe(container, { subtree: true, childList: true, characterData: true });
        const timer = setTimeout(() => {
          if (finished) return;
          finished = true;
          observer.disconnect();
          cleanup();
          reject(new Error(`Timed out waiting for terminal marker ${target}; screen=${JSON.stringify((container.textContent || '').slice(0, 400))}`));
        }, 60_000);
        check();
      });
    },
    { nativeFlag: isNative, target: sentinel },
  );
  await submitPreparedTerminalLine(page, isNative);
  const elapsedMs = await page.evaluate(() => window.__termBurstDone);
  // Wait one extra frame for final paint settle before reading screen matrix.
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => resolve())));
  const lines = await page.evaluate(readTerminalLinesInPage, isNative);
  return { elapsedMs, lines };
}

function summarizeCeremony(baseCalls, extraCalls) {
  const n = value => (typeof value === 'number' && Number.isFinite(value) ? value : 0);
  const digest = n(baseCalls['SubtleCrypto.digest']);
  return {
    locking: n(baseCalls['LockManager.request']),
    fingerprinting: digest,
    hashing: digest,
    serialization: n(baseCalls['JSON.parse']) + n(baseCalls['JSON.stringify']),
    encoding:
      n(baseCalls['TextEncoder.encode']) +
      n(baseCalls['TextEncoder.encodeInto']) +
      n(baseCalls['TextDecoder.decode']) +
      n(extraCalls.atob) +
      n(extraCalls.btoa),
    verification: 0,
    counting: n(baseCalls['WebSocket.send']),
    budgets: n(baseCalls['Storage.setItem']) + n(baseCalls['IDBFactory.open']),
    raw: { ...baseCalls, ...extraCalls },
  };
}

async function runNative(page) {
  const service = await startService({ binary, assets, report, localWeb: true });
  let failure;
  try {
    await stageWorkspaceFixtures(service.workspace);
    await connectWithLocalLaunch(page, service.launchUrl);
    const workspace = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-action="select-workspace"][data-workspace-id="${workspace.id}"]`).click();
    const sessionId = 'sess_term_bench';
    const opened = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1, 'mutation', {
      workspace_id: workspace.id,
      fresh: sessionId,
      agent_preset_id: null,
    });
    assert.equal(opened.status, 200);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator(`[data-session-id="${sessionId}"]`).click();
    // Publish session with 1 seed turn so terminal creation is authorized.
    const editor = page.locator('textarea[name="prompt"]');
    const seedPrompt = 'Storage corpus turn 01';
    await editor.fill(seedPrompt);
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({ hasText: 'Reviewed: ' + seedPrompt }).last().waitFor();
    await page.locator('[data-action="stop-turn"]').waitFor({ state: 'hidden' });

    if (ceremonyOnly) {
      await page.evaluate(() => {
        window.__rsiBenchmarkReadCalls();
        window.__rsiBenchmarkExtraCeremony();
      });
    }

    await chooseConversationAction(page, 'button[data-dock-tab="terminal"]');
    await page.locator('button[data-action="close-terminal"]').waitFor({ state: 'visible' });
    await page.locator('.rsi-terminal-view[data-testid="terminal-output"]').waitFor({ state: 'visible' });
    if (process.platform === 'win32') {
      await waitForTerminalText(page, true, '>', 20_000);
    }

    await sendTerminalLine(page, true, driverLaunchCommand(service.workspace, true));
    await waitForTerminalText(page, true, 'PTY_DRIVER_READY');

    const result = await executeMeasurements(page, true);
    await sendTerminalLine(page, true, 'quit');
    if (!ceremonyOnly) {
      Object.assign(result, await readDriverWriteTimings(service.workspace));
    }
    if (captureScreenshots) await page.screenshot({ path: join(report, 'terminal.png') });
    if (ceremonyOnly) {
      await page.locator('button[data-action="close-terminal"]').click();
      await page.locator('button[data-action="open-terminal"]').waitFor({ state: 'visible' });
      result.ceremony = summarizeCeremony(
        await page.evaluate(() => window.__rsiBenchmarkReadCalls()),
        await page.evaluate(() => window.__rsiBenchmarkExtraCeremony()),
      );
    }
    return result;
  } catch (error) {
    failure = error;
    if (!page.isClosed()) {
      await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    }
    throw error;
  } finally {
    await finishFixture(failure, () => service.close());
  }
}

async function runReference(page) {
  const provider = await messagesProvider();
  const workspace = await configureReferenceWorkspace(home);
  await stageWorkspaceFixtures(workspace);
  let shell;
  try {
    shell = launchShell({
      product,
      home,
      reference,
      environment: {
        DEEPSEEK_API_KEY: 'isolated-fixture-secret',
        DEEPSEEK_BASE_URL: provider.origin,
      },
    });
    const link = await shell.ticket;
    await page.goto(link, { waitUntil: 'domcontentloaded' });
    await page.getByRole('button', { name: 'Continue', exact: true }).click();
    const editor = page.locator('[data-composer-input][contenteditable="true"]');
    const send = page.getByRole('button', { name: 'Send message', exact: true });
    const onboarding = page.getByRole('heading', { name: 'Get started' });
    await onboarding.or(editor).first().waitFor();
    if (await onboarding.isVisible()) await page.getByRole('button', { name: 'Close', exact: true }).click();
    const selected = page.locator('[data-row-key^="session:"][aria-selected="true"]');
    await selected.getByText('New Session', { exact: true }).waitFor();

    const seedPrompt = 'Storage corpus turn 01';
    await fillReferenceSeed(editor, send, seedPrompt);
    await send.click();
    const deadline = Date.now() + 5_000;
    while (provider.requests.length === 0 && Date.now() < deadline) {
      await new Promise(resolve => setTimeout(resolve, 100));
    }
    if (provider.requests.length === 0 && (await editor.innerText()).trim() === '') {
      await fillReferenceSeed(editor, send, seedPrompt);
      await send.click();
    }
    await page.getByText('Reviewed: ' + seedPrompt, { exact: true }).last().waitFor();

    if (ceremonyOnly) {
      await page.evaluate(() => {
        window.__rsiBenchmarkReadCalls();
        window.__rsiBenchmarkExtraCeremony();
      });
    }

    await page.getByRole('button', { name: 'Open right sidebar', exact: true }).click();
    await page.locator('[data-sidebar-right-guide-entry="terminal"] button').first().click();
    await page.locator('[data-sidebar-terminal] .xterm-rows').waitFor({ state: 'visible', timeout: 30_000 });
    await page.locator('[data-sidebar-terminal] textarea').first().waitFor({ state: 'attached', timeout: 30_000 });
    // Let the interactive shell emit its initial prompt before launching the driver.
    if (process.platform === 'win32') {
      await waitForTerminalText(page, false, '>', 20_000);
    } else {
      await new Promise(resolve => setTimeout(resolve, 600));
    }

    await sendTerminalLine(page, false, driverLaunchCommand(workspace, false));
    await waitForTerminalText(page, false, 'PTY_DRIVER_READY');

    const result = await executeMeasurements(page, false);
    await sendTerminalLine(page, false, 'quit');
    if (!ceremonyOnly) {
      Object.assign(result, await readDriverWriteTimings(workspace));
    }
    if (captureScreenshots) await page.screenshot({ path: join(report, 'terminal.png') });
    if (ceremonyOnly) {
      result.ceremony = summarizeCeremony(
        await page.evaluate(() => window.__rsiBenchmarkReadCalls()),
        await page.evaluate(() => window.__rsiBenchmarkExtraCeremony()),
      );
    }
    return result;
  } catch (error) {
    if (!page.isClosed()) {
      await page.screenshot({ path: join(report, 'failure.png') }).catch(() => {});
    }
    throw new Error(`Reference terminal benchmark failed. ${shell?.diagnostic?.() ?? ''}`, { cause: error });
  } finally {
    await shell?.close().catch(() => {});
    await provider.close();
  }
}

async function executeMeasurements(page, isNative) {
  if (ceremonyOnly) {
    const burst = await measureBurst(page, isNative, '1m', '1M_00');
    return { mode: 'ceremony', lines_1mib: burst.lines };
  }
  const samples1m = [];
  let lines1m = [];
  for (let i = 0; i < WARMUP + SAMPLES; i++) {
    const tag = `1M_${String(i).padStart(2, '0')}`;
    const res = await measureBurst(page, isNative, '1m', tag);
    if (i >= WARMUP) samples1m.push(res.elapsedMs);
    lines1m = res.lines;
  }
  const samples5m = [];
  let lines5m = [];
  for (let i = 0; i < WARMUP + SAMPLES; i++) {
    const tag = `5M_${String(i).padStart(2, '0')}`;
    const res = await measureBurst(page, isNative, '5m', tag);
    if (i >= WARMUP) samples5m.push(res.elapsedMs);
    lines5m = res.lines;
  }
  return {
    bytes_1mib: ONE_MIB,
    bytes_5mib: FIVE_MIB,
    samples_1mib_ms: samples1m,
    samples_5mib_ms: samples5m,
    lines_1mib: lines1m,
    lines_5mib: lines5m,
  };
}

const browser = await chromium.launch(launchBrowserOptions());
try {
  const context = await browser.newContext({
    ignoreHTTPSErrors: true,
    locale: 'en',
    viewport: { width: 1440, height: 900 },
  });
  if (ceremonyOnly) {
    await context.addInitScript(instrumentBrowserOperations);
    await context.addInitScript(instrumentExtraCeremony);
  }
  const page = await context.newPage();
  page.setDefaultTimeout(45_000);
  const evidence = product === 'native' ? await runNative(page) : await runReference(page);
  await writeFile(
    join(report, ceremonyOnly ? 'ceremony.json' : 'result.json'),
    JSON.stringify({ product, browser: browser.version(), ...evidence }, null, 2),
  );
} finally {
  await browser.close();
}
