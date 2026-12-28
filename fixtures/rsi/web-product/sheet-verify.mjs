import assert from 'node:assert/strict';
import { copyFile, mkdir, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { chooseConversationAction, connectWithDeviceReceipt, isSessionSettled, launchBrowserOptions, protocols,
  fixtureDefaultWorkspace, rsiApi, waitForWorkbench } from './workbench-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';

const { write, utils } = createRequire(new URL('../../../apps/web/package.json', import.meta.url))('xlsx');
const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a fresh evidence directory');

async function writeSamples(workspace) {
  const book = utils.book_new();
  const inventory = utils.aoa_to_sheet([['SKU', null, 'Value'], ['0007', 3.5, 57]]);
  inventory['!cols'] = [{wch:18},{wch:11},{wch:10}];
  inventory['!merges'] = [utils.decode_range('A1:B1')];
  inventory.B2.z = '0.00';
  inventory.C2.f = '1+2';
  inventory.C2.bf = [7, 0, 0x1e, 1, 0, 0x1e, 2, 0, 0x03]; // BIFF8 encoding of 1+2
  utils.book_append_sheet(book, inventory, 'Inventory');
  const summary = utils.aoa_to_sheet([['批次', 'Internal header', '月份'], ['A-001', 'Internal number', '十二月'],
    ['Hidden row', 10, 11], ['Z-002', 12, '一月']]);
  summary['!cols'] = [{}, {hidden:true}];
  summary['!rows'] = [{}, {}, {hidden:true}];
  utils.book_append_sheet(book, summary, 'Summary');
  const empty = utils.aoa_to_sheet([['Hidden column']]);
  empty['!cols'] = [{hidden:true}];
  utils.book_append_sheet(book, empty, 'Empty');
  utils.book_append_sheet(book, utils.aoa_to_sheet([['Hidden']]), 'Internal');
  utils.book_set_sheet_visibility(book, 'Internal', 1);
  for (const format of ['xls', 'xlsx']) {
    await writeFile(join(workspace, 'stock.' + format), write(book, { type:'buffer', bookType:format }));
  }
  // xlwt wrote this BIFF8 file, including the ROW records omitted by our worksheet writer.
  await copyFile(new URL('../../../apps/web/test/fixtures/hidden-dimensions.xls', import.meta.url),
    join(workspace, 'hidden.xls'));
  const rows = Array.from({length:2000}, (_, i) => 'A-' + i + ',Ontario,2,North,Oak,5,4,1,2,5,3,' + i);
  await writeFile(join(workspace, 'orders.csv'), ['Order,Province,Stock,Site,Item,Mon,Tue,Wed,Thu,Fri,Sat,Sun',
    '"first ""order""","line one\nline two",0007,<b>North</b>'].concat(rows).join('\n'));
  await writeFile(join(workspace, 'sample.tsv'), Buffer.from('\ufeff编号\t金额\n0007\t=3+4', 'utf16le'));
  await writeFile(join(workspace, 'broken.xlsx'), 'plain text');
}

async function copySelection(grid) {
  await grid.evaluate(el => {
    el.ownerDocument.addEventListener('copy', event => {
      window.sheetCopy = {trusted:event.isTrusted, handled:event.defaultPrevented,
        text:event.clipboardData.getData('text/plain')};
    }, {once:true});
  });
  await grid.press('Control+c');
  const result = await grid.evaluate(() => window.sheetCopy);
  assert(result?.trusted && result.handled, 'the focused grid handles the native copy event');
  return result.text;
}

async function exercise(engine, name, locale) {
  const directory = join(report, name, locale);
  await mkdir(directory, {recursive:true});
  const browser = await engine.launch(launchBrowserOptions());
  let service, page;
  const errors = [], policies = [];
  const parserRequests = [];
  try {
    service = await startService({defaultWorkspace:true,binary:paired.binary, assets:paired.assets, report:directory});
    await writeSamples(service.workspace);
    const context = await browser.newContext({ ignoreHTTPSErrors:true, locale, hasTouch:true,
      colorScheme:locale === 'en' ? 'light' : 'dark', deviceScaleFactor:locale === 'en' ? 1 : 2,
      viewport:{width:1440, height:900} });
    page = await context.newPage();
    page.setDefaultTimeout(12_000);
    page.on('pageerror', error => errors.push(error.message));
    page.on('request', request => {
      const match = /\/assets\/preview-([a-z]+)\.js$/.exec(request.url());
      if (match) parserRequests.push(match[1]);
    });
    page.on('response', response => {
      if (response.url().endsWith('/preview-local.html')) policies.push(response.headers()['content-security-policy']);
    });
    await connectWithDeviceReceipt(page, service.origin, service.register('spreadsheet preview'));
    const ws = await fixtureDefaultWorkspace(page, service.home);
    const sessionId = 'sess_sheets_fixture';
    const opened = await rsiApi(page, protocols.session, 'session', 'workspace-conversation', 1,
      'mutation', {workspace_id:ws.id, fresh:sessionId, agent_preset_id:null});
    assert.equal(opened.status, 200);
    await page.reload();
    await waitForWorkbench(page);
    await page.locator('[data-action="new-session"]').click();
    await page.locator(`[data-session-id="${sessionId}"][aria-current="page"]`).waitFor();
    const prompt = 'Open the stock workbook';
    await page.locator('[data-composer-input]').fill(prompt);
    await page.locator('[data-action="send-prompt"]').click();
    await page.locator('.rsi-entry-assistant').filter({hasText:prompt}).waitFor();
    await waitUntil(() => isSessionSettled(page, sessionId), 'published Files session');
    await chooseConversationAction(page, '[data-dock-tab="files"]');
    await page.getByRole('separator').last().press('End');
    assert.deepEqual(parserRequests, []);
    const panel = page.locator('.rsi-dock-host:not([hidden]) .rsi-file-preview');
    const frameOnly = panel.frameLocator('iframe');
    const inlineOnly = panel.locator('.rsi-inline-preview');
    let frame = inlineOnly;
    const close = panel.getByRole('button', {name:locale === 'en' ? 'Close file preview' : '关闭文件预览'});
    const grid = () => frame.getByRole('grid');
    const warning = () => frame.locator('.sheet-warning:visible');
    const note = () => frame.getByRole('note');
    const activeAddress = async () => (await grid().getAttribute('aria-activedescendant'))?.split('-').at(-1);
    const message = locale === 'en' ? 'Formula results may be missing or out of date.' : '公式结果可能缺失或已过期。';
    async function open(file) {
      const useFrame = file.endsWith('.xls');
      frame = useFrame ? frameOnly : inlineOnly;
      await panel.getByRole('button', {name:file, exact:true}).click();
      if (useFrame) {
        await frame.locator('body').waitFor();
        assert.equal(await panel.locator('iframe').evaluate(el => el.contentDocument), null);
      } else {
        await inlineOnly.waitFor({ state: 'visible' });
      }
    }
    for (const format of ['xlsx', 'xls']) {
      await open('stock.' + format);
      assert.equal(await grid().getAttribute('aria-label'), 'Inventory');
      assert.equal(await warning().count(), 1);
      assert.equal(await warning().getAttribute('aria-label'), message);
      await warning().click();
      assert.equal(await note().innerText(), message);
      assert.ok(await grid().getAttribute('aria-describedby'));
      assert.equal(await grid().getAttribute('aria-describedby'), await note().getAttribute('id'));
      await warning().click();
      assert.deepEqual(parserRequests, format === 'xlsx' ? ['layout'] : ['layout','xls']);
      const selector = frame.getByRole('tablist');
      assert.deepEqual(await selector.getByRole('tab').allTextContents(), ['Inventory', 'Summary', 'Empty']);
      assert.deepEqual(await frame.locator('[data-row="1"]').allTextContents(), ['0007', '3.50', '57']);
      const banner = grid().getByRole('gridcell',{name:'SKU'});
      assert.equal(await banner.getAttribute('aria-colspan'),'2');
      assert(await banner.evaluate(el=>el.offsetWidth>el.nextElementSibling.offsetWidth*2));
      await banner.click();
      await grid().press('ArrowRight');
      assert.equal(await activeAddress(), 'C1');
      await grid().getByRole('gridcell', {name:'57', exact:true}).click();
      assert.equal(await frame.locator('output').innerText(), '=1+2');
      assert.equal(await copySelection(grid()), '57');
      if (format === 'xlsx') await page.screenshot({path:join(directory,'formula.png')});
      await selector.getByRole('tab',{selected:true}).press('ArrowRight');
      await frame.getByRole('gridcell', {name:'十二月'}).waitFor();
      assert.equal(await warning().count(), 0);
      assert.equal(await grid().getAttribute('aria-describedby'), null);
      assert.equal(await grid().getByRole('columnheader', {name:'B',exact:true}).count(), 0);
      await grid().press('ArrowDown');
      await grid().press('Shift+ArrowRight');
      assert.equal(await activeAddress(), 'C2');
      assert.equal(await copySelection(grid()), 'A-001\t十二月');
      // SheetJS emits hidden column metadata for both formats and row records for XLSX.
      if (format === 'xlsx') {
        await grid().press('Shift+ArrowDown');
        assert.equal(await activeAddress(), 'C4');
        assert.equal(await copySelection(grid()), 'A-001\t十二月\nZ-002\t一月');
        assert.equal(await grid().getByRole('rowheader', {name:'3',exact:true}).count(), 0);
        await page.screenshot({path:join(directory,'hidden-dimensions.png')});
      }
      await selector.getByRole('tab',{name:'Empty'}).click();
      await frame.locator('output').filter({hasText:locale === 'en' ? 'no visible cells' : '没有可见单元格'}).waitFor();
      assert.equal(await grid().getByRole('gridcell').count(), 0);
      await selector.getByRole('tab',{selected:true}).press('Home');
      await frame.locator('[role=gridcell][id$="-A1"]').waitFor();
      await close.click();
    }
    await open('hidden.xls');
    await frame.locator('[role=gridcell][id$="-A2"]').waitFor();
    await grid().press('Shift+ArrowRight');
    await grid().press('Shift+ArrowDown');
    assert.equal(await activeAddress(), 'D4');
    assert.equal(await copySelection(grid()), '2A\t2D\n4A\t4D');
    await close.click();
    await open('orders.csv');
    assert.equal(await grid().getAttribute('aria-rowcount'), '2003');
    assert.equal(await grid().getAttribute('aria-colcount'), '13');
    await grid().getByRole('gridcell', {name:'Order', exact:true}).waitFor();
    const cells = await grid().getByRole('gridcell').evaluateAll(nodes => {
      window.initialCells = nodes;
      return nodes.length;
    });
    await grid().press('ArrowDown');
    const detached = await grid().evaluate(async () => {
      await new Promise(requestAnimationFrame);
      return window.initialCells.filter(cell => !cell.isConnected).length;
    });
    assert.equal(detached, 0, `moving to A2 detached ${detached} of ${cells} visible grid cells`);
    assert.equal(await activeAddress(), 'A2');
    await grid().press('Shift+ArrowRight');
    assert.equal(await activeAddress(), 'B2');
    assert.deepEqual(await grid().getByRole('gridcell', {selected:true}).allTextContents(),
      ['first "order"', 'line one\nline two']);
    assert.equal(await copySelection(grid()), '"first ""order"""\t"line one\nline two"');
    await grid().press('ArrowRight');
    assert.equal(await frame.locator('output').innerText(), '0007');
    await grid().press('Control+End');
    await frame.locator('[role=gridcell][id$="-L2002"]').filter({hasText:'1999'}).waitFor();
    const visibleCells = await grid().getByRole('gridcell').count();
    assert(visibleCells < 500);
    assert.equal(await grid().evaluate(el =>
      Math.round(el.querySelector('.frozen').getBoundingClientRect().top - el.getBoundingClientRect().top)), 28);
    await grid().press('Control+Home');
    await grid().press('ArrowDown');
    assert.deepEqual(parserRequests, ['layout','xls']);
    await page.screenshot({path:join(directory,'desktop.png')});
    assert.equal(await activeAddress(), 'A2');
    await page.setViewportSize({width:390,height:844});
    assert.equal(await activeAddress(), 'A2');
    assert(await grid().evaluate(el => el === document.activeElement));
    await grid().press('Control+Home');
    await grid().press('End');
    await frame.locator('[role=gridcell][id$="-L1"]').waitFor();
    const mobile = await grid().evaluate(async el => {
      const frozen = el.querySelector('.frozen');
      const header = frozen.querySelector('.index').getBoundingClientRect();
      const fri = frozen.querySelector('[data-col="9"]');
      const sun = frozen.querySelector('[data-col="11"]');
      const left = fri.getBoundingClientRect().left - header.right;
      const right = el.getBoundingClientRect().left + el.clientWidth - sun.getBoundingClientRect().right;
      const paint = () => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const rowHeight = frozen.offsetHeight;
      el.scrollTop = el.clientHeight % rowHeight === rowHeight - 2 ? 4 : 1;
      await paint();
      const cells = [...el.querySelectorAll('[role=gridcell]')];
      el.scrollTop++;
      await paint();
      const detached = cells.filter(cell => !cell.isConnected).length;
      el.scrollTop = 0;
      return {left,right,friday:fri.textContent,sunday:sun.textContent,cells:cells.length,detached};
    });
    assert.equal(mobile.friday, 'Fri');
    assert.equal(mobile.sunday, 'Sun');
    assert.ok(mobile.left >= -1 && mobile.right >= -1, JSON.stringify(mobile));
    assert.equal(mobile.detached,0,JSON.stringify(mobile));
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 390);
    const zoomIn = frame.getByRole('button', {name:locale === 'en' ? 'Zoom in' : '放大'});
    const zoomOut = frame.getByRole('button', {name:locale === 'en' ? 'Zoom out' : '缩小'});
    mobile.zoomButtons = [];
    for (const control of [zoomIn, zoomOut]) {
      const size = await control.evaluate(el => {
        const {width, height} = el.getBoundingClientRect();
        return {width, height};
      });
      assert.ok(size.width >= 44 && size.height >= 44, JSON.stringify(size));
      mobile.zoomButtons.push(size);
    }
    await page.screenshot({path:join(directory,'mobile.png')});
    await zoomIn.click();
    await frame.getByText('125%', {exact:true}).waitFor();
    await zoomOut.click();
    await frame.getByText('100%', {exact:true}).waitFor();
    await close.click();
    await open('stock.xlsx');
    await grid().getByRole('gridcell', {name:'57', exact:true}).click();
    assert.equal(await frame.locator('output').innerText(), '=1+2');
    assert.ok(await frame.locator('.sheet-toolbar').evaluate(el => el.scrollWidth <= el.clientWidth));
    await warning().click();
    assert.equal(await note().innerText(), message);
    assert(await note().evaluate(el => el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().bottom <= innerHeight));
    await page.screenshot({path:join(directory,'formula-mobile.png')});
    await warning().click();
    await close.click();
    const selectedFile = panel.getByRole('button', {name:'stock.xlsx', exact:true});
    assert(await selectedFile.evaluate(el => el === document.activeElement));
    assert.equal(await page.locator('.rsi-file-preview iframe').count(),0);
    await open('sample.tsv');
    await grid().getByRole('gridcell', {name:'=3+4'}).click();
    assert.equal(await copySelection(grid()), '=3+4');
    assert.equal(await warning().count(), 0);
    const textSheet = page.locator('.rsi-inline-preview[data-preview-name="sample.tsv"] [role="grid"]');
    await page.locator('[data-dock-strip-tab="files"]').click();
    await open('broken.xlsx');
    await frame.getByRole('status').filter({hasText:locale === 'en' ? 'could not be read' : '无法将此文件'}).waitFor();
    assert.equal(await grid().count(), 0);
    await close.click();
    await textSheet.waitFor({state:'attached'});
    assert(await textSheet.isHidden());
    const layoutWorkers = () => page.workers().filter(worker => worker.url().endsWith('/preview-layout.js')).length;
    const warm = layoutWorkers();
    assert.equal(warm, 1);
    await page.locator('[data-close-dock-tab="files"]').click();
    await waitUntil(() => layoutWorkers() === 0, 'retire layout worker with an unrelated TSV retained');
    await textSheet.getByRole('gridcell', {name:'=3+4'}).click();
    assert.equal(await copySelection(textSheet), '=3+4');
    assert.equal(service.provider.requests.length, 1);
    assert.deepEqual(errors, []);
    assert.deepEqual(parserRequests, ['layout','xls']);
    assert.equal(policies.length, 2);
    for (const policy of policies) {
      assert.match(policy, /worker-src blob:/);
      assert.match(policy, /connect-src 'none'/);
      assert.match(policy, /sandbox allow-scripts(?:;|$)/);
    }
    await writeFile(join(directory,'result.json'), JSON.stringify({browser:browser.version(), locale,
      sha256:await paired.sha256(), parserRequests, startupParserRequests:0, visibleCells, totalCells:2002 * 12,
      selection:{visibleCells:cells,detached}, mobile, layoutWorkers:{warm,afterFilesClose:layoutWorkers()},
      hiddenDimensions:{xlsx:'A2:C4',xls:'A2:D4'},
      formats:['csv','tsv','xls','xlsx'], policy:policies[0], modelRequestsDuringPreview:0}, null, 2));
  } catch (error) {
    await recordTaskFailure(page, directory, {error:String(error), errors, policies, parserRequests,
      preview:await page?.frameLocator('.rsi-file-preview iframe').locator('body').innerText({timeout:1000}).catch(() => null)});
    throw error;
  } finally {
    try { await browser.close(); } finally { await service?.close(); }
  }
}
try {
  for (const name of browserNames(process.env.RSI_WEB_BROWSER)) {
    for (const locale of ['en','zh-CN']) await exercise({chromium,firefox}[name], name, locale);
  }
} finally { await closePaired(); }
