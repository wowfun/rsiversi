import assert from 'node:assert/strict';
import {copyFile, mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {attachSession, connectWithDeviceReceipt, launchBrowserOptions, registerWorkspace, waitForWorkbench} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to the output directory');
await mkdir(report, {recursive:true});
let service, browser;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, async configure({config}) {
    const directory = join(config,'agent-presets','notes');
    await mkdir(directory,{recursive:true});
    await copyFile(new URL('../../../crates/rsi/core/presets/standard/agent.profile.toml',import.meta.url),join(directory,'agent.profile.toml'));
    await writeFile(join(directory,'preset.toml'),'name = "Notebook"\ndescription = "Session notes"\n');
  }});
  browser = await chromium.launch(launchBrowserOptions());
  const results = [];
  for (const [locale, width] of [['en',1440], ['zh-CN',390]]) {
    const context = await browser.newContext({locale,ignoreHTTPSErrors:true,viewport:{width,height:844},hasTouch:width===390});
    try {
      const page = await context.newPage();
      await connectWithDeviceReceipt(page, service.origin, service.register(locale + ' preset editor'));
      const ws = await registerWorkspace(page, service.workspace);
      await page.reload();
      await waitForWorkbench(page);
      const workspace = page.locator('[data-action="select-blank-workspace"]');
      await workspace.selectOption(ws.id);
      const picker = page.locator('[data-action="choose-agent-preset"]');
      await picker.click({timeout:5000});
      const row = page.locator('button[data-preset="notes"]');
      await row.waitFor();
      await page.screenshot({path:join(report,locale+'-catalog.png')});
      assert(await row.evaluate(el => {const r=el.getBoundingClientRect();return el.contains(document.elementFromPoint(r.x+r.width/2,r.y+r.height/2));}));
      await row.click();
      assert.equal(await picker.textContent(), 'Notebook');
      assert(await picker.evaluate(el => el===document.activeElement));
      if (width === 390) await page.locator('[data-action="toggle-navigation"]:visible').click();
      await page.locator('[data-action="new-session"]').click();
      const identity = page.locator('.rsi-conversation-identity');
      const error = page.locator('.rsi-error-banner:visible');
      await identity.or(error).first().waitFor();
      if (!await identity.isVisible()) assert.fail(await error.innerText());
      const active = page.locator('.rsi-session-item[aria-current="page"]');
      if (!await active.count() && width===390) await page.locator('[data-action="toggle-navigation"]:visible').click();
      const id = await active.getAttribute('data-session-id');
      const {header} = await attachSession(page,id);
      assert.equal(header.agent_preset_id,'notes');
      results.push({locale,width,preset:header.agent_preset_id,session:id});
    } finally { await context.close(); }
  }
  assert.equal(service.provider.requests.length, 0);
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform,browser:browser.version(),results,provider_requests:0},null,2));
} finally {
  try {await browser?.close();} finally {try {await service?.close();} finally {await closePaired();}}
}
