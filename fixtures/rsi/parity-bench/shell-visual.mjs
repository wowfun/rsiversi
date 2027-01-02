import assert from 'node:assert/strict';
import { installVisualClock } from './visual-clock.mjs';
import visual from './visual-contract.json' with {type:'json'};
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { finishFixture } from '../web-product/cleanup.mjs';
import { configureReferenceWorkspace, launchShell } from './shell-process.mjs';
import { openIdleWorkbench } from './idle-workbench.mjs';
import { startConversation } from './conversation-visual.mjs';
import { openSettings, waitForTheme } from './workbench-settings.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, output, surface = 'blank'] = process.argv.slice(2);
const native = product === 'native';
const contract = visual.surfaces[surface];
const preset = surface === 'agent-presets' || surface === 'preset-source';
const pairing = surface === 'remote-pairing';
const models = surface === 'models-settings';
const settings = surface === 'settings' || models || preset || pairing;
const pluginItem = {
  'settings-agent-loop': { native: 'loop', ref: 'agent-loop', nativeReady: '[name="max_parallel_tool_calls"]', refReady: '#plugin-config-agent-loop-parallel' },
  'settings-subagent': { native: 'subagent', ref: 'subagent', nativeReady: '[name="max_depth"]', refReady: '#plugin-config-subagent-depth' },
  'settings-shell': { native: 'shell', ref: 'shell', nativeReady: '[name="timeout_ms"]', refReady: '#plugin-config-shell-timeout' },
  'settings-web-search': {
    native: 'search', ref: 'web-search',
    nativeReady: '#plugin-config-web-search-provider:has(option[value="exa"]:enabled):has(option[value="deepseek-search-api"]:enabled)',
    refReady: '#plugin-config-web-search-provider',
  },
}[surface];
const plugins = ['plugins', 'discover', 'connectors'].includes(surface) || Boolean(pluginItem);
const conversation = [
  'conversation', 'session-panel', 'terminal', 'file-preview', 'diff-review',
  'sidebar-browser', 'approval-and-questions', 'history-search', 'session-hover-card',
  'agent-team', 'deliverables', 'todo-and-plan', 'trajectory', 'sidebar-guide', 'subagent-sidechat',
  'subagent-split-tabs', 'command-execution-block', 'background-jobs-live',
].includes(surface);
const viewports = surface === 'narrow-rail-1024'
  ? [{ width: 1024, height: 768 }, { width: 1023, height: 768 }]
  : [{ width: 1440, height: 900 }, { width: 390, height: 844 }];

function pixelRects(locator, insetPx = 0) {
  return locator.evaluateAll((nodes, inset) => nodes.flatMap(node => {
    const rect = node.getBoundingClientRect();
    const pad = inset * devicePixelRatio;
    const left = Math.max(0, Math.floor(rect.left * devicePixelRatio + pad));
    const top = Math.max(0, Math.floor(rect.top * devicePixelRatio + pad));
    const right = Math.min(innerWidth * devicePixelRatio, Math.ceil(rect.right * devicePixelRatio - pad));
    const bottom = Math.min(innerHeight * devicePixelRatio, Math.ceil(rect.bottom * devicePixelRatio - pad));
    return right > left && bottom > top ? [[left, top, right, bottom]] : [];
  }), insetPx);
}

function workbenchUrl(page) {
  const {origin, pathname} = new URL(page.url());
  return origin + pathname;
}

async function openPlugins(page, first, compact) {
  const launcher = native ? page.locator('[data-action="open-plugins"]')
    : page.getByRole('button', {name:/^(Plugins|插件)$/});
  await launcher.click();
  const panel = page.locator('[data-plugin-panel]');
  // The first visual visit loads the plugin catalog on a cold Host.
  const shellItem = native ? panel.locator('#rsi-plugins-installed [data-settings-page="shell"]')
    : panel.getByRole('button', {name:/^(Shell|终端)$/});
  await shellItem.waitFor(first ? {timeout:180_000} : undefined);
  if (surface === 'plugins') return;
  if (pluginItem) {
    const item = native ? `#rsi-plugins-installed [data-settings-page="${pluginItem.native}"]`
      : `[data-plugin-item="${pluginItem.ref}"] button`;
    await panel.locator(item).first().click();
    const detail = panel.locator(native ? '.rsi-plugin-detail' : `[data-plugin-item-detail="${pluginItem.ref}"]`);
    await detail.locator(`:is(${native ? pluginItem.nativeReady : pluginItem.refReady}):visible`).first().waitFor();
    await detail.locator('[role="status"]').filter({hasText:/Loading|正在加载/i}).waitFor({state:'hidden'});
    if (surface === 'settings-web-search') {
      if (native) {
        assert.equal(await detail.locator('#plugin-config-web-search-provider').inputValue(), 'disabled');
        assert.equal(await detail.locator('input[type="password"]:visible').count(), 0);
      } else {
        assert.equal(await detail.locator('#plugin-config-web-search-billing:visible').count(), 0);
      }
    }
    return;
  }
  const discover = surface === 'discover';
  const add = panel.locator('[data-mine-group="connectors"]')
    .getByRole('button', {name:/^(Add MCP server|添加 MCP 服务器)$/});
  if (!discover && await add.isVisible()) return;
  const feature = discover ? /Custom plugin indexes|插件索引/ : /^(Connectors|连接器)$/;
  await panel.getByRole('button', {name:feature}).click();
  const toggle = panel.getByRole('switch', {
    name:native ? feature : discover ? /^(Enable Custom plugin indexes|启用 自定义插件索引)$/ : /^(Enable Connectors|启用 连接器)$/,
  });
  if (await toggle.getAttribute('aria-checked') === 'false') {
    await toggle.press('Space');
    await toggle.and(panel.locator('[aria-checked=true]:not([aria-busy=true])')).waitFor();
  }
  if (discover) {
    await panel.getByRole('tab', {name:/^(Discover|发现)$/}).click();
    await panel.getByText(/^(No plugin indexes yet|还没有插件索引)$/).waitFor();
  } else {
    // Both products must restore the enabled group on a fresh visit.
    await openIdleWorkbench(page, workbenchUrl(page), native, false);
    if (compact) {
      await (native ? page.locator('[data-action="toggle-navigation"]:visible')
        : page.getByRole('button',{name:/^(Open sidebar|打开侧边栏)$/})).click();
    }
    await launcher.click();
    await add.waitFor();
  }
}

let browser;
let shell;
let failure;
try {
  if (conversation) {
    shell = await startConversation({ product, home, reference, binary, assets, surface });
  } else {
    if (!native) await configureReferenceWorkspace(home, {searchLayout: surface === 'settings-web-search'});
    shell = launchShell({ product, home, reference, binary, assets });
  }
  const ticket = await shell.ticket;
  browser = await chromium.launch(launchBrowserOptions({args:['--force-color-profile=' + visual.colorProfile]}));
  const views = [];
  let storageState;
  let workbench;
  const displayTime = Number(process.env.RSI_PARITY_DISPLAY_MS ?? Date.now());
  for (const preference of visual.locales) {
    const locale = preference === 'Automatic' ? 'en' : preference;
    const browserLocale = preference === 'en' ? 'zh-CN' : 'en-US';
    for (const viewport of viewports) {
      for (const density of [1, 2]) {
        const compact = viewport.width <= 390;
        const name = `${preference}-${viewport.width}x${viewport.height}-${density}x`;
        let page;
        try {
          const context = await browser.newContext({
            locale:browserLocale, viewport, deviceScaleFactor: density, isMobile: compact, hasTouch: compact,
            colorScheme: 'light', reducedMotion: 'reduce', storageState,
          });
          page = await context.newPage();
          if (process.platform === 'linux') {
            const {sansSerif, simplifiedChinese} = visual.fontFamilies;
            const session = await context.newCDPSession(page);
            await session.send('Page.setFontFamilies', {
              fontFamilies:{sansSerif},
              forScripts:[{script:'Hans', fontFamilies:{sansSerif:simplifiedChinese}}],
            });
          }
          await installVisualClock(page, displayTime);
          const {composer, workspace} = conversation
            ? await shell.enter(page, workbench ?? ticket)
            : await openIdleWorkbench(page, workbench ?? ticket, native, !views.length);
          if (preference !== 'Automatic' && !views.some(view => view.locale === preference)) {
            const initial = await page.locator('html').getAttribute('lang');
            const dialog = await openSettings(page, native, initial.startsWith('zh') ? 'zh-CN' : 'en');
            if (native) {
              await dialog.locator('#rsi-setting-lang').selectOption(locale);
            } else {
              await dialog.getByRole('button', {name:/^(中文|简体中文|English)$/}).first().click();
              await page.getByRole('menu').getByText(locale === 'en' ? 'English' : /^(中文|简体中文)$/, {exact:true}).click();
            }
            await page.waitForFunction(code => document.documentElement.lang.split('-')[0] === code, locale.split('-')[0]);
            await page.keyboard.press('Escape');
            await dialog.waitFor({state:'hidden'});
          }
          const language = await page.waitForFunction(code => {
            const lang = document.documentElement.lang;
            return lang.split('-')[0] === code && lang;
          }, locale.split('-')[0]).then(handle => handle.jsonValue());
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
          if (compact && (settings || plugins || ['sidebar-more', 'schedule', 'workspace-view-options'].includes(surface))) {
            const toggle = native ? page.locator('[data-action="toggle-navigation"]:visible')
              : page.getByRole('button', {name: locale === 'en' ? 'Open sidebar' : '打开侧边栏', exact:true});
            await toggle.click();
          }
          if (conversation) {
            await shell.open(page, compact);
          } else if (surface === 'shortcuts') {
            await page.mouse.move(0, 0);
            overlay = page.getByRole('dialog', { name: /shortcuts|快捷键/i });
            for (let attempt = 0; attempt < 3; attempt++) {
              await page.evaluate(() => new Promise(resolve => requestIdleCallback(() => resolve(), { timeout: 300 })));
              await page.keyboard.press('Control+/');
              if (await overlay.isVisible().catch(() => false)) break;
              try {
                await overlay.waitFor({ timeout: 1000 });
                break;
              } catch {}
            }
            await overlay.getByRole('searchbox').waitFor();
          } else if (plugins) {
            await openPlugins(page, !views.length, compact);
          } else if (settings) {
            overlay = await openSettings(page, native, locale);
            if (models) {
              await overlay.getByRole(native ? 'tab' : 'button', {name:/^(Models|模型)$/}).click();
              await (native
                ? overlay.locator('[data-action="add-provider"]')
                : overlay.getByRole('button', {name:/^(Add model provider|添加模型提供商)$/})
              ).first().waitFor();
              await overlay.getByRole("heading", {name:/^(Auxiliary models|辅助模型)$/}).waitFor();
              if (native) await overlay.locator('[data-auxiliary-models][aria-busy="false"] select[name="model"]').waitFor();
            } else if (pairing) {
              await overlay.getByRole(native ? 'tab' : 'button', {name:/^(Remote connections?|远程连接)$/}).click();
              if (native) await overlay.locator('.rsi-remote fieldset:visible li').first().waitFor();
              else {
                const devices = overlay.getByRole('list', {name:/^(Devices|设备列表)$/});
                await devices.getByText(/^(This device|当前设备)$/).waitFor();
                assert.equal(await devices.getByRole('listitem').count(), 1, 'Each view must use the same reference owner');
              }
            } else if (preset) {
              await overlay.getByRole(native ? 'tab' : 'button', {name:locale === 'en' ? 'Session modes' : '会话模式', exact:true}).click();
              const agent = overlay.getByRole('button', {name:/^(View configuration|查看配置).*?(Agent Mode|智能体模式)/});
              await agent.waitFor();
              if (surface === 'preset-source') {
                sourceTrigger = agent;
                await sourceTrigger.press('Enter');
                overlay = page.getByRole('dialog').filter({has:page.locator('pre')}).last();
                const text = overlay.locator('pre');
                await text.waitFor();
                assert.ok((await text.innerText()).trim().length);
              }
            } else {
              const language = contract.components.find(item => item.name === 'language');
              await overlay.locator(language[product]).waitFor();
            }
          } else if (surface === 'schedule') {
            await page.getByRole('button', {name: locale === 'en' ? 'Automation tasks' : '自动化任务', exact:true}).click();
            await page.getByRole('searchbox').or(page.getByRole('textbox', {name:/search tasks|搜索任务/i})).first().waitFor();
            const empty = locale === 'en' ? 'No active automation tasks' : '没有已开启的自动化任务';
            await page.getByText(empty, {exact:true}).waitFor();
          } else if (surface === 'sidebar-more') {
            const panel = locale === 'en' ? 'Automation tasks' : '自动化任务';
            const unpin = native ? page.locator('[data-action="pin-schedules"]')
              : page.getByRole('button', {name: locale === 'en' ? 'Unpin ' + panel + ' from sidebar' : '从侧边栏取消固定' + panel, exact:true});
            await unpin.click();
            const more = page.getByRole('button', {name: locale === 'en' ? 'More' : '更多', exact:true});
            await more.click();
            overlay = page.getByRole('menu');
            await overlay.getByRole('menuitem', {name:panel, exact:true}).waitFor();
          } else if (surface === 'workspace-view-options') {
            const viewOptions = page.getByRole('button', {name: locale === 'en' ? 'View options' : '视图选项', exact:true});
            await viewOptions.click();
            overlay = page.getByRole('menu');
            await overlay.getByText(locale === 'en' ? 'In one list' : '单列表', {exact:true}).waitFor();
          }
          for (const theme of ['light', 'dark']) {
            await page.emulateMedia({ colorScheme: theme });
            await waitForTheme(page, native, theme);
            await page.evaluate(async () => {
              await document.fonts.ready;
              await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
            });
            const components = [];
            for (const spec of contract.components) {
              const [rect] = await pixelRects(page.locator(spec[product]));
              assert.ok(rect, 'Missing component ' + spec.name);
              components.push({name:spec.name, rect});
            }
            const masks = await pixelRects(page.locator(contract.masks.map(key => visual[key][product]).join(', ')));
            const dialogs = overlay ? await pixelRects(overlay) : [];
            const dialog = components.find(item => item.name === "dialog");
            if (dialog) assert.deepEqual([dialog.rect], dialogs, "Expected the active dialog");
            const id = `${name}-${theme}`;
            const link = contract.redact?.[product] ? page.locator(contract.redact[product]) : null;
            const redactions = link ? await pixelRects(link) : [];
            if (link) assert.equal(redactions.length, 1);
            await page.screenshot({path:join(output, id + '.png'), animations:'disabled', caret:'hide', mask:link ? [link] : []});
            views.push({ id, locale:preference, language, viewport, density, theme, masks, dialogs, components, redactions, workspace });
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
            workbench = workbenchUrl(page);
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
