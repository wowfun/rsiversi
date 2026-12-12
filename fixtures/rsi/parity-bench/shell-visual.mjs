import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';
import { openIdleWorkbench } from './idle-workbench.mjs';
import { startConversation } from './conversation-visual.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, output, surface = 'blank'] = process.argv.slice(2);
const native = product === 'native';
const preset = surface === 'agent-presets' || surface === 'preset-source';
const pairing = surface === 'remote-pairing';
const settings = surface === 'settings' || preset || pairing;
const plugins = ['plugins', 'discover', 'connectors'].includes(surface);
const conversation = ['conversation', 'session-panel', 'terminal', 'file-preview', 'agent-team', 'deliverables'].includes(surface);

function pixelRects(locator) {
  return locator.evaluateAll(nodes => nodes.flatMap(node => {
    const rect = node.getBoundingClientRect();
    const left = Math.max(0, Math.floor(rect.left * devicePixelRatio));
    const top = Math.max(0, Math.floor(rect.top * devicePixelRatio));
    const right = Math.min(innerWidth * devicePixelRatio, Math.ceil(rect.right * devicePixelRatio));
    const bottom = Math.min(innerHeight * devicePixelRatio, Math.ceil(rect.bottom * devicePixelRatio));
    return right > left && bottom > top ? [[left, top, right, bottom]] : [];
  }));
}

async function openPlugins(page) {
  if (native) {
    await page.locator('[data-action="open-plugins"]').click();
    await page.locator('#rsi-plugins-installed [data-settings-page="shell"]').waitFor();
    if (surface === 'plugins') return;
    await page.locator(`[data-plugin-tab="${surface}"]`).click();
    const panel = page.locator('#rsi-plugins-' + surface);
    if (surface === 'discover') await panel.getByRole('heading', {name:/^(No plugin sources yet|尚未添加插件源)$/}).waitFor();
    else await panel.getByText(/Add an HTTP server with OAuth|请先在 MCP 设置中添加/).waitFor();
    return;
  }
  await page.getByRole('button', {name:/^(Plugins|插件)$/}).click();
  await page.getByRole('heading', {name:/^(Built-in plugin settings|内置插件配置)$/}).waitFor();
  if (surface === 'plugins') return;
  const discover = surface === 'discover';
  const tab = page.getByRole('tab', {name:discover ? /^(Discover|发现)$/ : /^(Connectors|连接器)$/});
  if (!await tab.count()) {
    await page.getByRole('switch', {
      name:discover ? /Custom plugin indexes|插件索引/ : /Connectors|连接器/,
    }).click();
  }
  await tab.click();
  if (discover) await page.getByText(/^(No plugin indexes yet|还没有插件索引)$/).waitFor();
  else await page.getByRole('heading', {name:/^(Custom MCP servers|自定义 MCP 服务器)$/}).waitFor();
}

let browser;
let shell;
let failure;
try {
  if (conversation) {
    shell = await startConversation({ product, home, reference, binary, assets, surface });
  } else {
    if (!native) await configureReferenceWorkspace(home);
    shell = launchShell({ product, home, reference, binary, assets });
  }
  const ticket = await shell.ticket;
  browser = await chromium.launch(launchBrowserOptions());
  const views = [];
  let storageState;
  let workbench;
  for (const locale of ['en', 'zh-CN']) {
    for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
      for (const density of [1, 2]) {
        const compact = viewport.width === 390;
        const name = `${locale}-${viewport.width}x${viewport.height}-${density}x`;
        let page;
        try {
          const context = await browser.newContext({
            locale, viewport, deviceScaleFactor: density, isMobile: compact, hasTouch: compact,
            colorScheme: 'light', reducedMotion: 'reduce', storageState,
          });
          page = await context.newPage();
          const {composer, workspace} = conversation
            ? await shell.enter(page, workbench ?? ticket)
            : await openIdleWorkbench(page, workbench ?? ticket, native, !views.length);
          const language = await page.locator('html').getAttribute('lang');
          assert.equal(language.split('-')[0], locale.split('-')[0]);
          if (locale === 'zh-CN' && !views.some(view => view.locale === locale)) {
            const distinctGlyphs = await composer.evaluate(async element => {
              await document.fonts.ready;
              const canvas = document.createElement('canvas');
              canvas.width = canvas.height = 48;
              const context = canvas.getContext('2d', { willReadFrequently: true });
              context.font = '32px ' + getComputedStyle(element).fontFamily;
              function draw(glyph) {
                context.clearRect(0, 0, 48, 48);
                context.fillText(glyph, 2, 36);
                return context.getImageData(0, 0, 48, 48).data;
              }
              const first = draw('工');
              return draw('作').some((channel, i) => channel !== first[i]);
            });
            assert.ok(distinctGlyphs, 'Chinese glyphs look identical in the composer font. Install a Simplified Chinese font.');
          }
          let overlay;
          let sourceTrigger;
          if (compact && (settings || plugins || ['sidebar-more', 'schedule'].includes(surface))) {
            const toggle = native ? page.locator('[data-action="toggle-navigation"]:visible')
              : page.getByRole('button', {name: locale === 'en' ? 'Open sidebar' : '打开侧边栏', exact:true});
            await toggle.click();
          }
          if (conversation) {
            await shell.open(page, compact);
          } else if (surface === 'shortcuts') {
            await page.keyboard.press('Control+/');
            overlay = page.getByRole('dialog', { name: /shortcuts|快捷键/i });
            await overlay.waitFor();
          } else if (plugins) {
            await openPlugins(page);
          } else if (settings) {
            if (native) {
              await page.locator('[data-action="open-settings"]').click();
            } else {
              await page.getByRole('button', {name:locale === 'en' ? 'Account menu' : '账号菜单', exact:true}).click();
              await page.getByRole('menuitem', {name:locale === 'en' ? /^Settings\b/ : /^设置/}).click();
            }
            overlay = page.getByRole('dialog', {name:/^(Settings|设置中心|设置)$/});
            await overlay.getByRole('button', {name:/^(Close|关闭)$/}).waitFor();
            if (pairing) {
              await overlay.getByRole(native ? 'tab' : 'button', {name:/^(Remote connections?|远程连接)$/}).click();
              if (native) await overlay.locator('.rsi-remote fieldset:visible li').first().waitFor();
              else {
                const devices = overlay.getByRole('list', {name:/^(Devices|设备列表)$/});
                await devices.getByText(/^(This device|当前设备)$/).waitFor();
                assert.equal(await devices.getByRole('listitem').count(), 1, 'Each view must use the same reference owner');
              }
            } else if (preset) {
              await overlay.getByText(locale === 'en' ? 'Agent presets' : 'Agent 预设', {exact:true}).click();
              const standard = overlay.getByRole('button', {name:/^(View configuration|查看配置).*?(standard|标准模式)/i});
              await standard.waitFor();
              if (surface === 'preset-source') {
                sourceTrigger = standard;
                await sourceTrigger.press('Enter');
                overlay = page.getByRole('dialog').filter({has:page.locator('pre')}).last();
                const text = overlay.locator('pre');
                await text.waitFor();
                assert.ok((await text.innerText()).trim().length);
              }
            }
          } else if (surface === 'schedule') {
            if (native) await page.locator('[data-action="open-schedules"]').click();
            else await page.getByRole('button', {name: locale === 'en' ? 'Automation tasks' : '自动化任务', exact:true}).click();
            await page.getByRole('searchbox').or(page.getByRole('textbox', {name:/search tasks|搜索任务/i})).first().waitFor();
            const empty = native ? (locale === 'en' ? 'No active reminders' : '暂无进行中的提醒')
              : (locale === 'en' ? 'No active automation tasks' : '没有已开启的自动化任务');
            await page.getByText(empty, {exact:true}).waitFor();
          } else if (surface === 'sidebar-more') {
            const panel = native ? (locale === 'en' ? 'Scheduled reminders' : '计划提醒')
              : (locale === 'en' ? 'Automation tasks' : '自动化任务');
            const unpin = native ? page.locator('[data-action="pin-schedules"]')
              : page.getByRole('button', {name: locale === 'en' ? 'Unpin ' + panel + ' from sidebar' : '从侧边栏取消固定' + panel, exact:true});
            await unpin.click();
            const more = page.getByRole('button', {name: locale === 'en' ? 'More' : '更多', exact:true});
            await more.click();
            overlay = page.getByRole('menu');
            await overlay.getByRole('menuitem', {name:panel, exact:true}).waitFor();
          }
          for (const theme of ['light', 'dark']) {
            await page.emulateMedia({ colorScheme: theme });
            await page.waitForFunction(({ native, theme }) => {
              const root = document.documentElement;
              return (native ? root.dataset.theme : root.style.colorScheme) === theme;
            }, { native, theme });
            await page.evaluate(async () => {
              await document.fonts.ready;
              await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
            });
            const brand = page.locator(native
              ? '[data-slot="sidebar.brand.mark"] img, .rsi-brand-bar > strong, [data-slot="conversation.hero.brand.mark"] img'
              : '[class*="brandMark"] svg, [class*="brandName"] svg, [class*="localBuildTitle"], [class*="fishHitbox"] svg');
            const masks = await pixelRects(brand);
            const dialogs = overlay ? await pixelRects(overlay) : [];
            const id = `${name}-${theme}`;
            const link = pairing && !native ? overlay.locator('code') : null;
            const redactions = link ? await pixelRects(link) : [];
            if (link) assert.equal(redactions.length, 1);
            await page.screenshot({path:join(output, id + '.png'), animations:'disabled', mask:link ? [link] : []});
            views.push({ id, locale, language, viewport, density, theme, masks, dialogs, redactions, workspace });
          }
          if (conversation) await shell.leave(page, surface);
          if (sourceTrigger) {
            await page.keyboard.press('Escape');
            await overlay.waitFor({state:'hidden'});
            await sourceTrigger.evaluate(button => {
              if (document.activeElement !== button) throw new Error('Source viewer lost keyboard focus');
            });
          }
          if (!storageState) {
            storageState = pairing ? await context.storageState({indexedDB:true})
              : {cookies:await context.cookies(), origins:[]};
            for (const entry of storageState.origins) entry.localStorage = [];
            const {origin, pathname} = new URL(page.url());
            workbench = origin + pathname;
          }
          await context.close();
        } catch (error) {
          const line = error.stack?.match(/[\w-]+\.mjs:\d+/)?.[0];
          throw Error([product, surface, name, 'capture failed at', line, error.name].join(' '));
        }
      }
    }
  }
  console.log(JSON.stringify({ browser: browser.version(), views }));
} catch (error) {
  failure = error;
  throw error;
} finally {
  await finishFixture(failure, () => browser?.close(), () => shell?.close());
}
