import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { waitUntil } from '../web-product/service.mjs';
import { fillReferenceSeed } from './idle-workbench.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { configureReferenceWorkspace, referenceDesktopLaunch } from './shell-process.mjs';

const { _electron } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [reference, home, report, targetFile, python] = process.argv.slice(2);
const {view, workspace, active_workspace:corpus} = JSON.parse(await readFile(targetFile));
assert(['light','dark'].includes(view.theme));
const directory = await configureReferenceWorkspace(home, {theme:view.theme});
if (corpus) await writeFile(join(directory,corpus.file),corpus.contents,{flag:'wx'});
const profile = join(home, 'electron-profile');
await mkdir(profile);
const {options, hostEntry} = referenceDesktopLaunch(reference, home, profile, view.locale);
const provider = corpus ? await messagesProvider(corpus.prompt) : undefined;
if (provider) Object.assign(options.env, {DEEPSEEK_API_KEY:'isolated-fixture-secret',DEEPSEEK_BASE_URL:provider.origin});
let app;
try {
  app = await _electron.launch(options);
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
  const selectedWorkspace = (await selected.innerText()).trim();
  if (!corpus) assert.equal(selectedWorkspace, workspace);
  // Windows rounds the Electron content rectangle at fractional display scale.
  const size = await page.evaluate(() => ({width:innerWidth, height:innerHeight}));
  if (size.width !== view.width || size.height !== view.height) {
    await resize(2 * view.width - size.width, 2 * view.height - size.height);
  }
  await page.waitForFunction(({width, height}) => innerWidth === width && innerHeight === height, view);
  await page.waitForFunction(theme => document.documentElement.style.colorScheme === theme, view.theme);
  const measuredView = await page.evaluate(() => ({width:innerWidth,height:innerHeight,density:devicePixelRatio,
    locale:document.documentElement.lang,theme:document.documentElement.style.colorScheme}));
  assert.deepEqual(measuredView, view);
  const stop = page.getByRole('button',{name:/^(Stop generating|停止生成)$/});
  if (corpus) {
    const editor = page.locator('[data-composer-input][contenteditable="true"]');
    const send = page.getByRole('button',{name:/^(Send message|发送消息)$/});
    await fillReferenceSeed(editor,send,corpus.seed);
    await send.click();
    await page.getByText(corpus.answer,{exact:true}).last().waitFor();
    await stop.waitFor({state:'hidden'});
    await editor.fill(corpus.prompt);
    await send.click();
    await page.getByText(corpus.waiting,{exact:true}).last().waitFor();
    await stop.waitFor();
    await page.getByRole('button',{name:/^(Open right sidebar|打开右侧边栏)$/}).click();
    await page.getByText(/^(Workspace files|工作区文件)$/).click();
    await page.getByText(corpus.file,{exact:true}).first().click();
    await page.getByText(corpus.contents.trim(),{exact:true}).last().waitFor();
  }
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
    assert(await stop.isVisible(), 'Reply ended during sampling');
    assert.equal(await page.locator('[data-row-key^="session:"]').count(),1);
    provider.release();
    await page.getByText(corpus.released,{exact:false}).last().waitFor();
    await stop.waitFor({state:'hidden'});
    assert.deepEqual(provider.requests.filter(p => p === corpus.seed || p === corpus.prompt),
      [corpus.seed, corpus.prompt]);
  }
  await writeFile(join(report,mode+'-family.json'),JSON.stringify({renderer:'Electron', version,
    workspace:selectedWorkspace, view:measuredView, memory_samples:samples, ...(corpus && {active_workspace:corpus})},null,2));
} finally {
  try { await app?.close(); } finally { await provider?.close(); }
}
