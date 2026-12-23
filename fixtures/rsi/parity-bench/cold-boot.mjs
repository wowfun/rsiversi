import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import http from 'node:http';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { finishFixture } from '../web-product/cleanup.mjs';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { openIdleWorkbench } from './idle-workbench.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
const native = product === 'native';
const WARMUP = 1;
const SAMPLES = 5;
const ROUNDS = WARMUP + SAMPLES;
const BARE_SHELL_HTML =
  '<!doctype html><meta charset="utf-8"><button type="button">New session</button><textarea aria-label="Prompt"></textarea>';

async function measureAutomationFloor(browser) {
  const server = http.createServer((_req, res) => {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
    res.end(BARE_SHELL_HTML);
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const addr = server.address();
  const floorUrl = `http://127.0.0.1:${addr.port}/`;
  const floorSamples = [];
  try {
    for (let round = 0; round < ROUNDS; round++) {
      let context;
      try {
        const started = performance.now();
        context = await browser.newContext({ locale: 'en', viewport: { width: 1440, height: 900 } });
        const page = await context.newPage();
        await page.goto(floorUrl, { waitUntil: 'domcontentloaded' });
        const composer = page.locator('textarea');
        const newSession = page.getByRole('button', { name: /^new session$/i }).first();
        await composer.waitFor({ state: 'visible' });
        const ok = (await composer.isVisible()) && (await newSession.isVisible());
        const elapsed = performance.now() - started;
        assert(ok, `cold-boot floor round ${round} did not render bare shell`);
        if (round >= WARMUP) floorSamples.push(elapsed);
      } finally {
        await context?.close().catch(() => {});
      }
    }
  } finally {
    await new Promise(resolve => server.close(resolve));
  }
  return floorSamples;
}

await mkdir(report, { recursive: true });
let browser;
let failure;
try {
  browser = await chromium.launch(launchBrowserOptions());
  const floorSamples = await measureAutomationFloor(browser);
  const samples = [];
  let equivalent = true;
  for (let round = 0; round < ROUNDS; round++) {
    const roundHome = join(home, `round-${round}`);
    await mkdir(join(roundHome, 'Documents'), { recursive: true });
    if (process.platform === 'linux') {
      await mkdir(join(roundHome, '.config'), { recursive: true });
      await writeFile(join(roundHome, '.config', 'user-dirs.dirs'), 'XDG_DOCUMENTS_DIR="$HOME/Documents"\n');
    }
    if (!native) await configureReferenceWorkspace(roundHome, { disableTitleLlm: true });
    let shell;
    let context;
    try {
      const started = performance.now();
      shell = launchShell({ product, home: roundHome, reference, binary, assets });
      const ticket = await shell.ticket;
      context = await browser.newContext({ locale: 'en', viewport: { width: 1440, height: 900 } });
      const page = await context.newPage();
      const { composer, workspace } = await openIdleWorkbench(page, ticket, native, true);
      const elapsed = performance.now() - started;
      const newSession = page.getByRole('button', { name: /^new session$/i }).first();
      const ok = Boolean(workspace) && await composer.isVisible() && await newSession.isVisible();
      if (round >= WARMUP) {
        samples.push(elapsed);
        equivalent &&= ok;
      }
      assert(ok, `cold-boot round ${round} did not settle to actionable workbench`);
    } finally {
      await context?.close().catch(() => {});
      await shell?.close().catch(() => {});
    }
  }
  await writeFile(
    join(report, 'result.json'),
    JSON.stringify(
      {
        product,
        browser: browser.version(),
        samples_ms: samples,
        floor_samples_ms: floorSamples,
        work_equivalent: equivalent,
      },
      null,
      2,
    ),
  );
} catch (error) {
  failure = error;
  throw error;
} finally {
  await finishFixture(failure, () => browser?.close());
}
