import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { measureMemoryFloor } from './workflow-floor.mjs';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { waitForDefaultWorkspace } from './idle-workbench.mjs';
import { closeReferenceDesktop } from './shell-process.mjs';
import {
  prepareDesktop, withDesktopFloor, desktopPage, fitDesktopView, electron, seedWorkspace, heldPreview, settle
} from './desktop-workbench.mjs';

const [reference, home, report, targetFile, python] = process.argv.slice(2);
const {view, workspace, active_workspace:corpus} = JSON.parse(await readFile(targetFile));
const {options, hostEntry, provider} = await prepareDesktop(reference, home, view, corpus);
let app;
try {
  app = await electron.launch(options);
  const page = await desktopPage(app);
  const selectedWorkspace = await waitForDefaultWorkspace(page);
  if (!corpus) assert.equal(selectedWorkspace, workspace);
  const measuredView = await fitDesktopView(app,page,view);
  if (corpus) {
    await seedWorkspace(page,corpus);
    await heldPreview(page,corpus);
  }
  await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
  await new Promise(resolve => setTimeout(resolve, 200));
  const sampler = fileURLToPath(new URL('../process_memory.py', import.meta.url));
  const {pid, version} = await app.evaluate(() => ({pid:process.pid, version:process.versions.electron}));
  const {stdout} = await promisify(execFile)(python, [sampler, String(pid), '--host-child', hostEntry],
    {encoding:'utf8',windowsHide:true});
  const samples = JSON.parse(stdout);
  const mode = corpus ? 'active' : 'idle';
  const window = await app.browserWindow(page);
  try {
    const png = await window.evaluate(async w => {
      const frame = await w.capturePage();
      if (frame.isEmpty()) throw Error('Empty Electron window capture');
      return frame.toPNG().toString('base64');
    });
    await writeFile(join(report,mode+'-desktop.png'), Buffer.from(png,'base64'));
  } finally {
    await window.dispose();
  }
  if (corpus) {
    assert.equal(await page.locator('[data-row-key^="session:"]').count(),1);
    await settle(page,corpus,provider);
    assert.deepEqual(provider.requests.filter(p => p === corpus.seed || p === corpus.prompt),
      [corpus.seed, corpus.prompt]);
  }
  await closeReferenceDesktop(app);
  app = undefined;

  const blank = {renderer:'Electron', version};
  blank.view = await withDesktopFloor(home, options, measuredView, async (app, page, release) => {
    blank.memory_samples = await measureMemoryFloor(page, corpus, release, async () => {
      await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(done))));
      await new Promise(resolve => setTimeout(resolve, 200));
      const pid = await app.evaluate(() => process.pid);
      const {stdout} = await promisify(execFile)(python, [sampler, String(pid), '--hosts', String(pid)],
        {encoding:'utf8', windowsHide:true});
      await page.screenshot({path:join(report,'blank-desktop.png')});
      return JSON.parse(stdout);
    });
  });
  await writeFile(join(report,'blank-family.json'), JSON.stringify(blank,null,2));

  await writeFile(join(report,mode+'-family.json'),JSON.stringify({renderer:'Electron', version,
    workspace:selectedWorkspace, view:measuredView, memory_samples:samples, ...(corpus && {active_workspace:corpus})},null,2));
} finally {
  try { await closeReferenceDesktop(app); } finally { await provider?.close(); }
}
