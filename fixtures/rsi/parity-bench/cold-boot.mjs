import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { once } from 'node:events';
import { createServer } from 'node:http';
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

const server = createServer((_req, res) => {
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end(BARE_SHELL_HTML);
});
let browser;

async function measure(roundHome) {
  let shell, context, failure;
  try {
    const started = performance.now();
    if (roundHome) shell = launchShell({product, home:roundHome, reference, binary, assets});
    const url = shell ? await shell.ticket : 'http://127.0.0.1:' + server.address().port + '/';
    context = await browser.newContext({locale:'en', viewport:{width:1440, height:900}});
    const page = await context.newPage();
    let composer, workspace;
    if (shell) {
      const ready = await openIdleWorkbench(page, url, native, true);
      workspace = ready.workspace;
      assert(workspace);
      composer = ready.composer;
    } else {
      await page.goto(url, {waitUntil:'domcontentloaded'});
      composer = page.locator('textarea');
    }
    await composer.and(page.locator('textarea:enabled,[contenteditable=true],[contenteditable=plaintext-only]')).waitFor();
    await page.getByRole('button', {name:/^new session$/i, disabled:false}).first().waitFor();
    return {elapsed:performance.now() - started, workspace};
  } catch (error) {
    failure = error;
    throw error;
  } finally {
    await finishFixture(failure, () => context?.close(), () => shell?.close());
  }
}

await mkdir(report, {recursive:true});
let failure;
try {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  browser = await chromium.launch(launchBrowserOptions());
  const checks = [];
  const samples = [];
  const floorSamples = [];
  for (let round = 0; round < ROUNDS; round++) {
    const roundHome = join(home, `round-${round}`);
    await mkdir(join(roundHome, 'Documents'), { recursive: true });
    if (process.platform === 'linux') {
      await mkdir(join(roundHome, '.config'), { recursive: true });
      await writeFile(join(roundHome, '.config', 'user-dirs.dirs'), 'XDG_DOCUMENTS_DIR="$HOME/Documents"\n');
    }
    if (!native) await configureReferenceWorkspace(roundHome, { disableTitleLlm: true });
    const {elapsed, workspace} = await measure(roundHome);
    const floor = await measure();
    if (round >= WARMUP) {
      samples.push(elapsed);
      floorSamples.push(floor.elapsed);
      checks.push(workspace);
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
        checks,
      },
      null,
      2,
    ),
  );
} catch (error) {
  failure = error;
  throw error;
} finally {
  await finishFixture(failure, () => browser?.close(), () => server.close());
}
