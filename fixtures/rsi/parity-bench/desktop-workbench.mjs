import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createRequire } from 'node:module';
import { fillReferenceSeed } from './idle-workbench.mjs';
import { waitUntil } from '../web-product/service.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { configureReferenceWorkspace, referenceDesktopLaunch } from './shell-process.mjs';

export const { _electron:electron } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

export async function prepareDesktop(reference, home, view, corpus) {
  assert(['light','dark'].includes(view.theme));
  const directory = await configureReferenceWorkspace(home, view);
  if (corpus) await writeFile(join(directory,corpus.file),corpus.contents,{flag:'wx'});
  const profile = join(home, 'electron-profile');
  await mkdir(profile);
  const {options, hostEntry} = referenceDesktopLaunch(reference, home, profile, view.locale);
  const provider = corpus ? await messagesProvider(corpus.prompt) : undefined;
  if (provider) Object.assign(options.env, {DEEPSEEK_API_KEY:'isolated-fixture-secret',DEEPSEEK_BASE_URL:provider.origin});
  return {options, hostEntry, provider};
}

export async function desktopPage(app) {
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
  return page;
}

export async function selectWorkspace(page) {
  await page.getByRole('treeitem', {name:/^(Default workspace|默认工作区)$/}).waitFor();
  const chooser = page.getByRole('button', {name:/^(Choose workspace|选择工作区)$/});
  if (await chooser.isVisible()) {
    await chooser.click();
    await page.getByRole('menuitem', {name:/Default workspace|默认工作区/}).click();
  }
  const selected = page.locator('[class*="_composerHero"] button').filter({hasText:/^(Default workspace|默认工作区)$/});
  await selected.waitFor();
  return (await selected.innerText()).trim();
}

export async function fitDesktopView(app, page, view) {
  const resize = async (width, height) => {
    const window = await app.browserWindow(page);
    try { await window.evaluate((w, size) => w.setContentSize(...size), [width, height]); }
    finally { await window.dispose(); }
  };
  await resize(view.width, view.height);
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
  return measuredView;
}

const editor = page => page.locator('[data-composer-input][contenteditable="true"]');
const send = page => page.getByRole('button',{name:/^(Send message|发送消息)$/});
export const stop = page => page.getByRole('button',{name:/^(Stop generating|停止生成)$/});

export async function seedWorkspace(page, corpus) {
  await fillReferenceSeed(editor(page),send(page),corpus.seed);
  await send(page).click();
  await page.getByText(corpus.answer,{exact:true}).last().waitFor();
  await stop(page).waitFor({state:'hidden'});
}

export async function heldPreview(page, corpus) {
  await fillReferenceSeed(editor(page),send(page),corpus.prompt);
  await send(page).click();
  await page.getByText(corpus.waiting,{exact:true}).last().waitFor();
  await stop(page).waitFor();
  await page.getByRole('button',{name:/^(Open right sidebar|打开右侧边栏)$/}).click();
  await page.getByText(/^(Workspace files|工作区文件)$/).click();
  await page.getByText(corpus.file,{exact:true}).first().click();
  await page.getByText(corpus.contents.trim(),{exact:true}).last().waitFor();
}

export async function settle(page, corpus, provider) {
  assert(await stop(page).isVisible(), 'Reply ended before the preview was released');
  provider.release();
  await page.getByText(corpus.released,{exact:false}).last().waitFor();
  await stop(page).waitFor({state:'hidden'});
}
