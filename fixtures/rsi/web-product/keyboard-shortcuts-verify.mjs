import assert from 'node:assert/strict';
import {mkdir,writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {paired,closePaired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithDeviceReceipt,launchBrowserOptions} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
await mkdir(report,{recursive:true});
let service,browser;
try {
  service = await startService({binary:paired.binary,assets:paired.assets,report});
  browser = await chromium.launch(launchBrowserOptions());
  const results = [];
  for (const [locale,width] of [['en',1440],['zh-CN',390]]) {
    const context = await browser.newContext({locale,viewport:{width,height:900},ignoreHTTPSErrors:true});
    try {
      const page = await context.newPage();
      await connectWithDeviceReceipt(page,service.origin,service.register('shortcuts '+locale));
      const prompt = page.locator('textarea[name="prompt"]');
      await prompt.focus();
      await page.keyboard.press('Control+/');
      const title = locale === 'en' ? 'Keyboard shortcuts' : '键盘快捷键';
      const dialog = page.getByRole('dialog',{name:title,exact:true});
      await dialog.waitFor({timeout:5000});
      const commands = await dialog.locator('dt').allTextContents();
      assert(commands.includes(locale === 'en' ? 'Search conversations' : '搜索会话'));
      assert(await dialog.getByText('Ctrl',{exact:true}).first().isVisible());
      assert(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth));
      await page.screenshot({path:join(report,locale+'-shortcuts.png')});
      await page.keyboard.press('Escape');
      await dialog.waitFor({state:'detached'});
      assert(await prompt.evaluate(el=>el===document.activeElement));
      if (width < 768) await page.locator('[data-action="toggle-navigation"]:visible').click();
      await page.locator('[data-action="open-settings"]').click();
      await page.locator('[data-settings-tab="appearance"]').click();
      const opener = page.getByRole('button',{name:title,exact:true});
      await opener.click();
      await dialog.getByRole('button',{name:locale==='en'?'Close':'关闭',exact:true}).click();
      await dialog.waitFor({state:'detached'});
      assert(await opener.evaluate(el=>el===document.activeElement));
      results.push({locale,width,commands});
    } finally {await context.close();}
  }
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform,results},null,2));
} finally {
  try {await browser?.close();} finally {try {await service?.close();} finally {await closePaired();}}
}
