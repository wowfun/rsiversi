import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {appendFile, mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithDeviceReceipt, launchBrowserOptions} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to the output directory');
await mkdir(report, {recursive:true});
const name = 'fixture.notebook';
const source = `export function activate({slots}) {
  const title = document.documentElement.lang.startsWith('zh') ? '笔记本' : 'Notebook';
  return slots.register({id:'notes', order:0, title, slot:'settings.section', render(host, context) {
    const label = document.createElement('label');
    label.textContent = title;
    const input = document.createElement('input');
    label.append(input);
    const button = document.createElement('button');
    button.textContent = 'OK';
    button.onclick = context.props.close;
    host.append(label, button);
  }});
}`;

let service, browser;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, async configure({config, run}) {
    const directory = join(config, 'notebook-source');
    await mkdir(join(directory, 'client'), {recursive:true, mode:0o700});
    await writeFile(join(directory,'client/index.js'), source);
    await writeFile(join(directory,'package.json'), JSON.stringify({
      format:2, name, version:'1.0.0', target:'portable', dependencies:[],
      files:[{path:'client/index.js', bytes:Buffer.byteLength(source), digest:createHash('sha256').update(source).digest('hex'), executable:false}],
      exports:{client:{kind:'web_assets',path:'client'}}, requires:[{name:'rsi-web-assets-api',version:5}],
    }));
    run(['plugin','install','--local',directory]);
    const configJson = JSON.stringify({enabled_web_modules:[{package:name, export:'client', abi:'rsi-esm-v1', entry:'index.js'}]});
    await appendFile(join(config,'host-profiles/fixture/host.profile.toml'),
      '\n[[steps]]\nkind = "patch"\ntarget = "rsi-plugin-host"\nconfig_json = '+JSON.stringify(configJson)+'\n');
  }});
  browser = await chromium.launch(launchBrowserOptions());
  const results = [];
  for (const locale of ['en', 'zh-CN']) {
    const context = await browser.newContext({locale, ignoreHTTPSErrors:true, viewport:{width:1000,height:800}});
    const page = await context.newPage();
    await connectWithDeviceReceipt(page, service.origin, service.register(locale + ' notebook verification'));
    const entry = await page.evaluate(name => window.__RSI_WEB_BOOT__.modules.find(m => m.id === name), name);
    assert(entry, 'installed and enabled package must appear in the served boot manifest');
    assert.equal(entry.abi, 'rsi-esm-v1');
    await page.locator('[data-action="open-settings"]').click();
    const dialog = page.getByRole('dialog');
    const title = locale === 'en' ? 'Notebook' : '笔记本';
    await dialog.getByRole('tab', {name:title}).click();
    const panel = dialog.getByRole('tabpanel', {name:title});
    const input = panel.getByRole('textbox', {name:title});
    await input.fill(locale === 'en' ? 'Release notes' : '发布笔记');
    await page.screenshot({path:join(report,locale+'.png')});
    results.push({locale, entry:entry.entry_url, draft:await input.inputValue()});
    await panel.getByRole('button', {name:'OK'}).click();
    assert(await dialog.isHidden());
    assert(await page.locator('[data-action="open-settings"]').evaluate(el => el === document.activeElement));
    await context.close();
  }
  assert.equal(service.provider.requests.length, 0);
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform,browser:browser.version(),results,provider_requests:0},null,2));
} finally {
  try { await browser?.close(); }
  finally { try { await service?.close(); } finally { await closePaired(); } }
}
