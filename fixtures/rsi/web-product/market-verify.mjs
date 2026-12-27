import assert from 'node:assert/strict';
import { digest, pin, serveMarket } from './market-repositories.mjs';
import { mkdir } from 'node:fs/promises';
import { join } from 'node:path';
import { closePaired, paired } from './paired-env.mjs';
import { startService } from './service.mjs';
import {
  connectWithDeviceReceipt, connectWithLocalLaunch, waitForWorkbench, launchWorkbenchBrowser, writeBrowserResult, protocols, rsiApi,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
const {requests, repository, transfers, server, repositories} = await serveMarket();
const api = (page, action, body = {}) => rsiApi(page, protocols.configuration, 'package-market',
  action, ['status','discover','install','remove'].includes(action) ? 2 : 1,
  ['status','operation-status'].includes(action) ? 'read' : 'mutation', body);
const manifest = (source, name) => digest(repositories.get(source).get(name + '/package.json'));
const results = [];
let browser;

async function exercise(locale, width, height, colorScheme) {
  const dir = join(report,locale);
  await mkdir(dir, {recursive:true});
  const service = await startService({binary:paired.binary, assets:paired.assets, report:dir, localWeb:true});
  const context = await browser.newContext({locale, viewport:{width,height}, colorScheme, hasTouch:width<500});
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.name));
  page.setDefaultTimeout(15_000);
  const panel = page.locator('#rsi-plugins-discover');
  const notice = panel.getByRole('status');
  const installed = async () => {
    const response = await api(page,'status');
    assert.equal(response.status, 200);
    return response.body.installed.map(entry => entry.name);
  };
  const selected = name => panel.locator('[data-package="' + name + '"]');
  const remove = name => selected(name).getByRole('button', {name:/^(Remove|卸载)$/});
  const confirm = panel.locator('dialog footer button').last();
  const screen = async file => {
    assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth && document.documentElement.scrollWidth <= innerWidth));
    await page.screenshot({path:join(dir,file + '.png')});
  };
  async function open() {
    await connectWithLocalLaunch(page, service.launchUrl);
    await openDiscover();
  }
  async function openPlugins() {
    if (!await page.locator('[data-action="open-plugins"]:visible').count()) {
      await page.locator('[data-action="toggle-navigation"]:visible').first().click();
    }
    await page.locator('[data-action="open-plugins"]:visible').click();
    await page.locator('[data-plugin-tab="installed"]').waitFor();
  }
  async function openDiscover() {
    await openPlugins();
    const discover = page.locator('[data-plugin-tab="discover"]');
    if (!await discover.count()) {
      await page.locator('[data-aux-row="custom-indexes"]').click();
      const feature = page.getByRole('switch',{name:/Custom plugin indexes|插件索引/});
      assert.equal(await feature.getAttribute('aria-checked'),'false');
      await feature.press('Space');
    }
    await discover.waitFor();
    const header = page.locator('[data-plugin-panel] > header');
    assert(await header.locator('[data-action=close-plugins]').evaluate(button =>
      getComputedStyle(button).opacity === '1'), 'Back must be visible without hovering');
    if (width < 500) {
      await page.setViewportSize({width:280,height});
      assert(await header.locator('button:visible').evaluateAll(buttons => buttons.every(button => {
        const rect = button.getBoundingClientRect();
        return rect.width >= 44 && rect.height >= 44 && rect.left >= 0 && rect.right <= innerWidth &&
          button.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
      })), 'all plugin header actions must fit and remain usable at 280 pixels');
      await page.setViewportSize({width,height});
    }
    await discover.click();
    await panel.locator('summary:visible, .rsi-discover-empty button:visible').first().waitFor();
  }
  async function discover(name, key = pin, save = false) {
    const source = repository(name);
    if (!await panel.locator('input[name=name]').isVisible()) {
      await panel.locator('summary:visible, .rsi-discover-empty button:visible').first().click();
    }
    await panel.locator('input[name=name]').fill(source.name);
    await panel.locator('input[type=url]').fill(source.url);
    await panel.locator('input[name=public_key]').fill(key);
    await panel.locator('form input[type=checkbox]').setChecked(save);
    await panel.locator('form button').click();
  }
  try {
    const initial = requests.length;
    await open();
    const setup = panel.locator('summary:visible, .rsi-discover-empty button:visible').first();
    const name = panel.locator('input[name=name]');
    assert(!await name.isVisible());
    assert.equal(await panel.getByRole('button').count(),1);
    await screen('empty');
    await setup.press('Enter');
    await name.waitFor();
    await page.keyboard.press('Tab');
    assert(await name.evaluate(field => field === document.activeElement));
    assert.equal(requests.length,initial);
    await screen('source');
    await page.locator('[data-action="close-plugins"]').click();
    await openPlugins();
    await page.locator('[data-action="add-plugin-options"]').click();
    await page.locator('.rsi-plugins-add-item:has(strong)').click();
    await panel.locator('input[name=name]:focus').waitFor();
    assert.equal(requests.length,initial);
    const guest = await browser.newPage({locale});
    try {
      await connectWithDeviceReceipt(guest,service.origin,service.register('Package guest'));
      for (const [operation, body] of [['status',{}],['discover',{source:repository('first')}],
        ['review',{listing:'unknown',name:'preview'}],['operation-status',{operation_id:'unknown'}],
        ['cancel',{operation_id:'unknown'}]]) {
        assert.equal((await api(guest,operation,body)).status,401);
      }
      assert.equal(requests.length,initial);
    } finally { await guest.close(); }
    const initialVersion = (await api(page,'status')).body.sources_version;
    await discover('first','0'.repeat(64),true);
    await notice.filter({hasText:/could not be verified|无法验证/}).waitFor();
    assert.equal((await api(page,'status')).body.listing,null);
    assert(!(await api(page,'status')).body.sources);
    await discover('first',pin,true);
    const query = panel.getByRole('searchbox');
    await query.waitFor();
    const first = (await api(page,'status')).body;
    assert.deepEqual(first.sources,[repository('first')]);
    const stale = await api(page,'discover',{source:repository('first'),save_version:initialVersion});
    assert.equal(stale.status,422);
    const review = async () => {
      const reply = await api(page,'review',{listing:first.listing.id,name:'editor'});
      assert.equal(reply.status,200);
      assert.equal(reply.body.source_id,'first');
      assert.equal(reply.body.manifest_sha256,manifest('first','editor'));
      assert.deepEqual(reply.body.dependency_closure_digests,{palette:manifest('first','palette')});
      return reply.body;
    };
    const dismissed = await review();
    await api(page,'cancel',{operation_id:dismissed.operation_id});
    assert.equal((await api(page,'install',dismissed)).status,422);
    const old = await review();
    const current = await review();
    const loaded = requests.length;
    for (const invalid of [old, {...current,source_id:'second'}, {...current,manifest_sha256:manifest('second','editor')},
      {...current,dependency_closure_digests:{}}, {...current,dependency_closure_digests:{palette:manifest('second','palette')}}]) {
      assert.equal((await api(page,'install',invalid)).status,422);
    }
    assert.equal(requests.length,loaded);
    await query.fill('EDIT');
    assert.equal(await panel.locator('[data-package]:visible').count(),1);
    await selected('editor').getByRole('button').click();
    await panel.locator('dialog').getByText(pin).waitFor();
    await panel.locator('dialog').getByText(manifest('first','palette')).waitFor();
    const lines = await panel.locator('dialog .rsi-market-digest').evaluateAll(fields =>
      fields.map(el => Math.round(el.getBoundingClientRect().height / parseFloat(getComputedStyle(el).lineHeight))));
    assert.deepEqual(lines, Array(3).fill(width < 500 ? 2 : 1));
    await screen('review');
    await confirm.press('Escape');
    await confirm.waitFor({state:'hidden'});
    assert.deepEqual(requests.slice(loaded),['/first/editor/package.json','/first/palette/package.json']);
    await selected('editor').getByRole('button').click();
    transfers.tamper = true;
    await confirm.click();
    await notice.filter({hasText:/could not be verified|无法验证/}).waitFor();
    assert.deepEqual(await installed(),[]);
    transfers.tamper = false;
    await query.fill('');
    const progress = panel.locator('.rsi-market-progress');
    async function pausedDownload(check) {
      const entered = Promise.withResolvers();
      const resume = Promise.withResolvers();
      transfers.pause = () => { entered.resolve(); return resume.promise; };
      try {
        await selected('preview').getByRole('button').click();
        await confirm.click();
        await progress.waitFor();
        await Promise.race([entered.promise, page.waitForTimeout(15_000)]);
        assert.equal(requests.at(-1),'/first/preview/profile.toml');
        const item = (await api(page,'status')).body.operation;
        assert.equal(item.phase,'installing');
        assert.equal(item.source_id,'first');
        await check(item.operation_id);
        return item.operation_id;
      } finally {
        transfers.pause = undefined;
        resume.resolve();
      }
    }
    const phase = async operation_id => (await api(page,'operation-status',{operation_id})).body.phase;
    const cancelled = await pausedDownload(async id => {
      await progress.getByRole('button').click();
      await notice.filter({hasText:/Installation cancelled|安装已取消/}).waitFor();
      assert.equal(await phase(id),'cancelled');
    });
    assert.deepEqual(await installed(),[]);
    const operation = await pausedDownload(async id => {
      await discover('second',pin,true);
      await panel.locator('summary').filter({hasText:'second'}).waitFor();
      assert.equal(await phase(id),'installing');
      const selection = (await api(page,'status')).body;
      assert.deepEqual(selection.sources,[repository('first'),repository('second')]);
      assert.equal(selection.listing.source.name,'second');
      await screen('switch');
      await page.locator('[data-action=close-plugins]').click();
      await page.reload();
      await waitForWorkbench(page);
      await openDiscover();
      await progress.getByText(/first/).waitFor();
      await screen('resumed');
      assert.equal(await phase(id),'installing');
    });
    await progress.waitFor({state:'hidden'});
    await remove('preview').waitFor();
    assert.equal(await phase(operation),'installed');
    assert.equal((await api(page,'operation-status',{operation_id:cancelled})).body,null);
    assert.equal((await api(page,'cancel',{operation_id:operation})).body.phase,'installed');
    assert.deepEqual((await api(page,'status')).body.installed,
      [{name:'preview',digest:manifest('first','preview')}]);
    assert.notEqual(manifest('first','preview'),manifest('second','preview'));
    assert(!requests.includes('/second/preview/profile.toml'));
    await remove('preview').click();
    await confirm.click();
    await remove('preview').waitFor({state:'hidden'});
    await panel.locator('summary').filter({hasText:'second'}).waitFor();
    await selected('editor').getByRole('button').click();
    await confirm.click();
    await remove('editor').waitFor();
    assert.deepEqual(await installed(),['editor','palette']);
    assert.equal(await selected('editor').count(),1);
    assert.equal(await selected('palette').count(),1);
    const filter = panel.getByRole('searchbox');
    await filter.fill('edit');
    await remove('editor').waitFor();
    assert(!await remove('palette').isVisible());
    await filter.clear();
    await screen('installed');
    await remove('palette').click();
    await confirm.click();
    await notice.filter({hasText:/editor requires palette|editor 依赖 palette/}).waitFor();
    assert.deepEqual(await installed(),['editor','palette']);
    await screen('required');
    await discover('first');
    await selected('editor').getByRole('button',{name:/^(Replace|替换)$/}).waitFor();
    const beforeRestart = requests.length;
    await service.restart();
    await open();
    assert.equal(requests.length,beforeRestart);
    const restored = (await api(page,'status')).body;
    assert.equal(restored.listing,null);
    assert.equal(restored.operation,null);
    assert.deepEqual(restored.sources,[repository('first'),repository('second')]);
    await panel.locator('.rsi-market-saved button').filter({hasText:'first'}).waitFor();
    await screen('saved');
    await panel.locator('.rsi-market-saved button').filter({hasText:'second'}).click();
    await panel.locator('summary').filter({hasText:'second'}).waitFor();
    assert.deepEqual(await installed(),['editor','palette']);
    await panel.locator('summary').click();
    const forget = panel.getByRole('button',{name:/Forget saved source|移除已保存的源/});
    await forget.first().click();
    await forget.last().click();
    await forget.first().waitFor({state:'hidden'});
    assert(!(await api(page,'status')).body.sources);
    for (const name of ['editor','palette']) {
      await remove(name).click();
      await confirm.click();
      await remove(name).waitFor({state:'hidden'});
    }
    assert.deepEqual(await installed(),[]);
    assert.deepEqual(errors,[]);
    results.push({locale,width,height,colorScheme,guestStatus:401,explicitNetwork:true,localSearch:true,
      wrongKeyRejected:true,tamperSelected:0,invalidReviewsRejected:6,reviewReleased:true,digestLines:lines,switchedDuringDownload:true,
      cancelled:true,reconnected:true,firstDigestPreserved:true,lateCancel:'installed',savedSources:2,forgotten:2,
      installed:['editor','palette'],required:true,restartSource:null,removed:3});
  } finally {
    transfers.tamper = false;
    await context.close();
    await service.close();
  }
}

try {
  browser = await launchWorkbenchBrowser();
  await exercise('en',1440,900,'light');
  await exercise('zh-CN',390,844,'dark');
  await writeBrowserResult(join(report,'result.json'), browser, {results});
} finally {
  try { await browser?.close(); } finally {
    server.close();
    await closePaired();
  }
}
