import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { waitUntil } from '../web-product/service.mjs';
import { configureReferenceWorkspace, referenceDesktopLaunch } from './shell-process.mjs';

const { _electron } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [reference, home, report, targetFile, python] = process.argv.slice(2);
const {view, workspace} = JSON.parse(await readFile(targetFile));
await configureReferenceWorkspace(home);
const profile = join(home, 'electron-profile');
await mkdir(profile);
const {options, hostEntry} = referenceDesktopLaunch(reference, home, profile, view.locale);
const app = await _electron.launch(options);
try {
  let page;
  await waitUntil(async () => {
    for (const window of app.windows()) {
      const proceed = window.getByRole('button', {name:/^(Continue|继续)$/});
      if (await proceed.isVisible()) { await proceed.click(); continue; }
      const onboarding = window.getByRole('heading', {name:/^(Get started|开始使用|开始设置)$/});
      if (await onboarding.isVisible()) { await window.getByRole('button', {name:/^(Close|关闭)$/}).click(); continue; }
      if (await window.locator('[data-composer-input]').first().isVisible()) { page = window; return true; }
    }
  }, 'desktop workbench', 120000);
  const resize = async (width, height) => {
    const window = await app.browserWindow(page);
    try { await window.evaluate((w, size) => w.setContentSize(...size), [width, height]); }
    finally { await window.dispose(); }
  };
  await resize(view.width, view.height);
  await page.getByRole('treeitem', {name:/^(Default workspace|默认工作区)$/}).waitFor();
  const chooser = page.getByRole('button', {name:/^(Choose workspace|选择工作区)$/});
  if (await chooser.isVisible()) {
    await chooser.click();
    await page.getByRole('menuitem', {name:/Default workspace|默认工作区/}).click();
  }
  const selected = page.locator('[class*="_composerHero"] button').filter({hasText:/^(Default workspace|默认工作区)$/});
  await selected.waitFor();
  assert.equal((await selected.innerText()).trim(), workspace);
  // Windows rounds the Electron content rectangle at fractional display scale.
  const size = await page.evaluate(() => ({width:innerWidth, height:innerHeight}));
  if (size.width !== view.width || size.height !== view.height) {
    await resize(2 * view.width - size.width, 2 * view.height - size.height);
  }
  await page.waitForFunction(({width, height}) => innerWidth === width && innerHeight === height, view);
  const measuredView = await page.evaluate(() => ({width:innerWidth,height:innerHeight,density:devicePixelRatio,
    locale:document.documentElement.lang}));
  assert.deepEqual(measuredView, view);
  const sampler = fileURLToPath(new URL('../process_memory.py', import.meta.url));
  const {pid, version} = await app.evaluate(() => ({pid:process.pid, version:process.versions.electron}));
  const samples = JSON.parse(execFileSync(python, [sampler, String(pid), '--host-child', hostEntry],
    {encoding:'utf8',windowsHide:true}));
  await page.screenshot({path:join(report, 'idle-desktop.png')});
  await writeFile(join(report,'idle-family.json'),JSON.stringify({renderer:'Electron', version,
    workspace, view:measuredView, memory_samples:samples},null,2));
} finally {
  await app.close();
}
