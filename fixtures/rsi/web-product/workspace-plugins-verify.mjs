import assert from 'node:assert/strict';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {decodeMuxFrame, MuxFrameKind} from '../../../apps/web/src/kernel/mux-client.ts';
import {closePaired, paired} from './paired-env.mjs';
import {startService} from './service.mjs';
import {connectWithDeviceReceipt, launchBrowserOptions, registerWorkspace} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a new report directory');
await mkdir(report, {recursive:true});
let browser, service;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, async configure({workspace}) {
    const dir = join(workspace, '.rsi/plugins/release-notes');
    await mkdir(dir, {recursive:true});
    await writeFile(join(dir, 'plugin.json'), JSON.stringify({
      format_version:1, id:'release-notes', title:'Release notes', kind:'declarative', slot:'transcript_card',
    }));
    await writeFile(join(dir, 'view.json'), JSON.stringify({title:'Release notes', elements:[{kind:'text',text:'Review completed'}]}));
  }});
  browser = await chromium.launch(launchBrowserOptions());
  async function device(label) {
    const context = await browser.newContext({ignoreHTTPSErrors:true, locale:'en', viewport:{width:1440,height:900}});
    const page = await context.newPage();
    await connectWithDeviceReceipt(page, service.origin, service.register(label));
    return page;
  }
  const editor = await device('approval editor');
  let editorReads = 0;
  function countListRead(path) {
    if (path.endsWith('/workspace-plugins/list/1/read')) editorReads++;
  }
  editor.on('request', request => countListRead(new URL(request.url()).pathname));
  editor.on('websocket', socket => socket.on('framesent', ({payload}) => {
    if (Buffer.isBuffer(payload) && payload[0] === MuxFrameKind.OpenCall) {
      countListRead(JSON.parse(Buffer.from(decodeMuxFrame(payload).jsonBytes).toString()).path);
    }
  }));
  const {id} = await registerWorkspace(editor, service.workspace);
  await editor.reload();
  const viewer = await device('approval observer');
  for (const page of [editor,viewer]) {
    await page.locator('[data-action="select-workspace"][data-workspace-id="' + id + '"]').click();
    await page.locator('[data-action="open-plugins"]').click();
    await page.locator('[data-plugin-tab="workspace"]').click();
    await page.getByRole('button',{name:'Approve',exact:true}).waitFor();
  }
  assert(editorReads > 0, 'opening the management tab must read the current workspace files');
  const before = editorReads;
  await editor.getByRole('button',{name:'Approve',exact:true}).click();
  const disable = '[data-action="disable-workspace-plugin-release-notes"]';
  await viewer.locator(disable).waitFor();
  await viewer.screenshot({path:join(report,'approved.png')});
  await editor.locator(disable).click();
  await viewer.locator('[data-action="enable-workspace-plugin-release-notes"]').waitFor();
  await editor.locator('[data-action="enable-workspace-plugin-release-notes"]').waitFor();
  await viewer.screenshot({path:join(report,'disabled.png')});
  assert.equal(service.provider.requests.length, 0);
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform, browser:browser.version(),
    devices:2, observed:['approval_required','approved','disabled'], mutation_list_reads:editorReads - before,
    provider_requests:0},null,2));
  assert.equal(editorReads - before, 0);
} finally {
  try { await browser?.close(); }
  finally { try { await service?.close(); } finally { await closePaired(); } }
}
