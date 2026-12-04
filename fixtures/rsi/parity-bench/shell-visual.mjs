import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';
import { launchShell } from './shell-process.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, output] = process.argv.slice(2);
const native = product === 'native';
const shell = launchShell({ product, home, reference, binary, assets });
let browser;
try {
  const ticket = await shell.ticket;
  browser = await chromium.launch(launchBrowserOptions());
  const views = [];
  let cookies;
  let workbench;
  for (const locale of ['en', 'zh-CN']) {
    for (const viewport of [{ width: 1440, height: 900 }, { width: 390, height: 844 }]) {
      for (const density of [1, 2]) {
        const compact = viewport.width === 390;
        const context = await browser.newContext({
          locale, viewport, deviceScaleFactor: density, isMobile: compact, hasTouch: compact,
          colorScheme: 'light', reducedMotion: 'reduce',
        });
        const page = await context.newPage();
        const name = `${locale}-${viewport.width}x${viewport.height}-${density}x`;
        try {
          if (cookies) await context.addCookies(cookies);
          await page.goto(workbench ?? ticket, { waitUntil: 'domcontentloaded' })
            .catch(() => { throw Error('Shell navigation failed'); });
          if (!native) {
            if (!views.length) await page.getByRole('button', { name: /^(Continue|继续)$/ }).click();
            await page.getByRole('heading', { name: /^(Get started|开始使用|开始设置)$/ }).waitFor();
            await page.getByRole('button', { name: /^(Close|关闭)$/ }).click();
          }
          const composer = page.locator(native ? '.rsi-composer-input' : '[data-input-scroll] [data-placeholder]');
          await composer.waitFor({ state: 'visible' });
          if (native && !cookies) {
            cookies = await context.cookies();
            workbench = page.url();
          }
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
              ? '.rsi-brand-bar > img, .rsi-brand-bar > strong, .rsi-empty-state h2 > img'
              : '[class*="brandMark"] svg, [class*="brandName"] svg, [class*="localBuildTitle"], [class*="fishHitbox"] svg');
            const masks = await brand.evaluateAll(nodes => nodes.flatMap(node => {
              const rect = node.getBoundingClientRect();
              const left = Math.max(0, Math.floor(rect.left * devicePixelRatio));
              const top = Math.max(0, Math.floor(rect.top * devicePixelRatio));
              const right = Math.min(innerWidth * devicePixelRatio, Math.ceil(rect.right * devicePixelRatio));
              const bottom = Math.min(innerHeight * devicePixelRatio, Math.ceil(rect.bottom * devicePixelRatio));
              return right > left && bottom > top ? [[left, top, right, bottom]] : [];
            }));
            const id = `${name}-${theme}`;
            await page.screenshot({ path: join(output, id + '.png'), animations: 'disabled' });
            views.push({ id, locale, language, viewport, density, theme, masks });
          }
        } catch (error) {
          await page.screenshot({ path: join(output, name + '-failure.png') });
          throw Error(`${product} ${name}: ${error.message}`);
        } finally {
          await context.close();
        }
      }
    }
  }
  console.log(JSON.stringify({ browser: browser.version(), views }));
} finally {
  try { await browser?.close(); } finally { await shell.close(); }
}
