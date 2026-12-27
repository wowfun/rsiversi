import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { measureWorkflowFloor, startWorkflowFloor } from './workflow-floor.mjs';
import { fileURLToPath } from 'node:url';
import { waitForDefaultWorkspace } from './idle-workbench.mjs';
import { closeReferenceDesktop } from './shell-process.mjs';
import { waitUntil } from '../web-product/service.mjs';
import { acknowledgeDurableTurn } from './cold-turn.mjs';
import {
  prepareDesktop, desktopPage, fitDesktopView, electron, seedWorkspace, heldPreview, settle, stop
} from './desktop-workbench.mjs';

const [reference, home, report, python, target] = process.argv.slice(2);
const {view} = JSON.parse(await readFile(target));
const corpus = JSON.parse(await readFile(new URL('../active-workspace.json', import.meta.url)));
const {options, hostEntry, provider} = await prepareDesktop(reference, home, view, corpus);

let app, page, session;
const visible = text => page.getByText(text,{exact:true}).last().waitFor();
async function launch() {
  app = await electron.launch(options);
  page = await desktopPage(app);
  if (session) {
    const startView = performance.now();
    const measuredView = await fitDesktopView(app,page,view);
    const fit = performance.now() - startView;
    await page.locator('[data-row-key='+JSON.stringify(session)+']').click();
    await visible(corpus.answer);
    return {measuredView,fit};
  }
}
async function shutdown() {
  const pid = await app.evaluate(() => process.pid);
  const sampler = fileURLToPath(new URL('../process_memory.py', import.meta.url));
  const child = Number(execFileSync(python, [sampler, String(pid), '--identify-child', hostEntry], {windowsHide:true}));
  const closing = app;
  app = undefined;
  await closeReferenceDesktop(closing);
  for (const processId of [pid,child]) {
    await waitUntil(() => {
      try { process.kill(processId,0); return false; }
      catch (error) { if (error.code === 'ESRCH') return true; throw error; }
    },'desktop process exit',30000);
  }
}

let phase = 'seed';
try {
  await launch();
  await waitForDefaultWorkspace(page);
  await seedWorkspace(page,corpus);
  session = await page.locator('[data-row-key^="session:"][aria-selected="true"]').getAttribute('data-row-key');
  assert(session);
  phase = 'seed shutdown';
  await shutdown();

  phase = 'launch';
  const started = performance.now();
  const {measuredView,fit} = await launch();
  phase = 'search';
  await page.getByRole('button',{name:/^(Search sessions|搜索会话)$/}).click();
  await page.getByPlaceholder(/^(Search sessions|搜索会话)$/).fill(corpus.seed);
  await page.getByRole('treeitem').filter({hasText:corpus.seed}).click();
  await page.locator('[data-row-key='+JSON.stringify(session)+'][aria-selected="true"]').waitFor();
  await visible(corpus.answer);
  phase = 'held preview';
  const from = provider.requests.length;
  await heldPreview(page,corpus);
  phase = 'settle';
  await settle(page,corpus,provider);
  const times = {fit,settled:performance.now()-started};
  phase = 'durable turn';
  const durable = await acknowledgeDurableTurn(page,false,session,corpus.prompt);
  times.durable = performance.now()-started;
  await page.screenshot({path:join(report,'settled.png')});
  await shutdown();

  phase = 'reopen';
  await launch();
  await visible(corpus.prompt);
  await page.getByText(/Waiting for fixture release\.[\s\S]*Fixture released the model stream\./).last().waitFor();
  await stop(page).waitFor({state:'hidden'});
  await page.screenshot({path:join(report,'reopened.png')});
  await shutdown();
  assert.deepEqual(provider.requests.slice(from),[corpus.prompt]);
  assert.deepEqual(provider.requests.filter(p=>p===corpus.seed||p===corpus.prompt),[corpus.seed,corpus.prompt]);

  phase = 'driver floor';
  const blankDir = join(home, 'driver-electron');
  const blankProfile = join(blankDir, 'profile');
  await mkdir(blankProfile, { recursive: true });
  const blankMain = join(blankDir, 'main.cjs');
  await writeFile(blankMain, `
    const {app, BrowserWindow} = require('electron');
    app.whenReady().then(() => {
      const window = new BrowserWindow({width:${view.width}, height:${view.height}, useContentSize:true});
      window.loadURL(process.env.DRIVER_TICKET);
    });
  `);
  const driverStart = performance.now();
  const floor = await startWorkflowFloor(view);
  let blankApp, driver_view;
  try {
    blankApp = await electron.launch({
      executablePath:options.executablePath, cwd:blankDir,
      args:['--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]',
            '--user-data-dir=' + blankProfile, blankMain],
      env:{...options.env,DRIVER_TICKET:floor.ticket},
      chromiumSandbox:true, timeout:120000,
    });
    const blankPage = await blankApp.firstWindow();
    await blankPage.locator('#open').waitFor();
    driver_view = await fitDesktopView(blankApp,blankPage,view);
    Object.assign(times, await measureWorkflowFloor(blankPage,corpus,floor.release,() => performance.now()-driverStart));
    await blankPage.screenshot({path:join(report,'driver.png')});
  } finally {
    try { await blankApp?.close(); } finally { await floor.close(); }
  }

  await writeFile(join(report,'workflow.json'), JSON.stringify({renderer:'Electron',view:measuredView,driver_view,times,durable:{...durable,reopened:true}}));
} catch (error) {
  console.error('Desktop workflow failed at',phase,error.name,error.stack?.match(/desktop-(?:workbench|workflow)\.mjs:\d+/)?.[0] ?? '',
    provider.requests.map(p => p === corpus.prompt ? 'prompt' : p === corpus.seed ? 'seed' : 'auxiliary'));
  process.exitCode=1;
} finally {
  try { await closeReferenceDesktop(app); } finally { await provider.close(); }
}
