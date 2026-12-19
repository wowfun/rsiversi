import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { createRequire } from 'node:module';
import { sendReferenceSeed } from './idle-workbench.mjs';
import { waitUntil } from '../web-product/service.mjs';
import { messagesProvider } from './messages-provider.mjs';
import { configureReferenceWorkspace, referenceDesktopLaunch } from './shell-process.mjs';

export const { _electron:electron } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

export async function prepareDesktop(reference, home, view, corpus) {
  assert(['light','dark'].includes(view.theme));
  const directory = await configureReferenceWorkspace(home, {...view, desktop:true});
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
      const setup = window.locator('#entry-actions #api-key');
      if (await setup.isVisible()) {
        await setup.click();
        await window.locator('#key-actions #skip-key').click();
        continue;
      }
      const onboarding = window.getByRole('heading', {name:/^(Get started|开始使用|开始设置)$/});
      if (await onboarding.isVisible()) { await window.getByRole('button', {name:/^(Close|关闭)$/}).click(); continue; }
      if (await window.locator('[data-composer-input]').first().isVisible()) { page = window; return true; }
    }
  }, 'desktop workbench', 120000);
  return page;
}

export async function fitDesktopView(app, page, view) {
  const window = await app.browserWindow(page);
  try {
    await window.evaluate((win, {width, height}) => {
      const {x, y} = win.getContentBounds();
      const box = {};
      let w, h;
      const resize = () => {
        win.setContentBounds(box);
        [w, h] = win.getContentSize();
        return w === width && h === height;
      };
      // Fractional scaling can skip a size entirely at one window origin.
      // Move only the axis that still misses after correcting the size.
      for (const offset of [0, 1, -1]) {
        if (w !== width) { box.x = x + offset; box.width = width; }
        if (h !== height) { box.y = y + offset; box.height = height; }
        if (resize()) return;
        box.width += width - w;
        box.height += height - h;
        if (resize()) return;
      }
    }, view);
  } finally { await window.dispose(); }
  await page.waitForFunction(({width, height, theme}) => innerWidth === width && innerHeight === height &&
    document.documentElement.style.colorScheme === theme, view);
  const measuredView = await page.evaluate(() => ({width:innerWidth,height:innerHeight,density:devicePixelRatio,
    locale:document.documentElement.lang,theme:document.documentElement.style.colorScheme}));
  assert.deepEqual(measuredView, view);
  return measuredView;
}

const editor = page => page.locator('[data-composer-input][contenteditable="true"]');
const send = page => page.getByRole('button',{name:/^(Send message|发送消息)$/});
export const stop = page => page.getByRole('button',{name:/^(Stop generating|停止生成)$/});

export async function seedWorkspace(page, corpus) {
  await sendReferenceSeed(editor(page),send(page),corpus.seed);
  await page.getByText(corpus.answer,{exact:true}).last().waitFor();
  await stop(page).waitFor({state:'hidden'});
}

export async function heldPreview(page, corpus) {
  await editor(page).fill(corpus.prompt);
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
