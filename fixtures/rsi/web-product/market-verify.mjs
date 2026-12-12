import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, sign } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { closePaired, paired } from './paired-env.mjs';
import { startService } from './service.mjs';
import {
  connectWithDeviceReceipt, connectWithLocalLaunch, launchBrowserOptions, protocols, rsiApi,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
const digest = value => createHash('sha256').update(value).digest('hex');
const bytes = value => Buffer.from(JSON.stringify(value));
const { publicKey, privateKey } = generateKeyPairSync('ed25519');
const pin = publicKey.export({ type:'spki', format:'der' }).subarray(-32).toString('hex');

function publish(name) {
  const responses = new Map();
  const packages = {};
  function pkg(id, dependencies = []) {
    const contents = Buffer.from('format = 1\n# ' + name + ' ' + id + '\n');
    const manifest = bytes({
      format:2, name:id, version:'1', target:'portable', dependencies, requires:[],
      files:[{path:'profile.toml',bytes:contents.length,digest:digest(contents),executable:false}],
      exports:{main:{kind:'application_profile',path:'profile.toml'}},
    });
    const target = {manifest:id + '/package.json',digest:digest(manifest)};
    packages[id] = {portable:target};
    responses.set(target.manifest, manifest);
    responses.set(id + '/profile.toml', contents);
    return {name:id,digest:target.digest};
  }
  const base = pkg('palette');
  pkg('editor', [base]);
  pkg('preview');
  const now = Math.floor(Date.now()/1000);
  const payload = bytes({format:1,name,sequence:1,issued:now-60,expires:now+3600,packages});
  responses.set('repository.json', bytes({
    payload:payload.toString('hex'), signature:sign(null,payload,privateKey).toString('hex'),
  }));
  return responses;
}

const repositories = new Map(['first','second'].map(name => [name, publish(name)]));
const requests = [];
let tamper = false;
let pause;
const server = createServer(async (req,res) => {
  const [, name, ...parts] = req.url.split('/');
  const path = parts.join('/');
  const response = repositories.get(name)?.get(path);
  if (!response) return res.writeHead(404).end();
  requests.push(req.url);
  if (pause && path === 'preview/profile.toml') await pause();
  if (tamper && path === 'palette/profile.toml') {
    const changed = Buffer.from(response);
    changed[0] ^= 1;
    return res.end(changed);
  }
  res.end(response);
});
await new Promise(resolve => server.listen(0,'127.0.0.1',resolve));
const repository = name => ({ name, url:'http://127.0.0.1:' + server.address().port + '/' + name, public_key:pin });
const api = (page, action, body = {}) => rsiApi(page, protocols.configuration, 'package-market',
  action, 1, action === 'status' ? 'read' : 'mutation', body);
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
    if (!await page.locator('[data-action="open-plugins"]:visible').count()) {
      await page.locator('[data-action="toggle-navigation"]:visible').first().click();
    }
    await page.locator('[data-action="open-plugins"]:visible').click();
    await page.locator('[data-plugin-tab="discover"]').click();
    await panel.locator('summary').waitFor();
  }
  async function discover(name, key = pin) {
    const source = repository(name);
    if (!await panel.locator('input[name=name]').isVisible()) await panel.locator('summary').click();
    await panel.locator('input[name=name]').fill(source.name);
    await panel.locator('input[type=url]').fill(source.url);
    await panel.locator('input[name=public_key]').fill(key);
    await panel.locator('form button').click();
  }
  try {
    const initial = requests.length;
    await open();
    const setup = panel.locator('summary');
    const name = panel.locator('input[name=name]');
    assert(!await name.isVisible());
    await screen('empty');
    await setup.press('Enter');
    await name.waitFor();
    await page.keyboard.press('Tab');
    assert(await name.evaluate(field => field === document.activeElement));
    assert.equal(requests.length,initial);
    await screen('source');
    const guest = await browser.newPage({locale});
    try {
      await connectWithDeviceReceipt(guest,service.origin,service.register('Package guest'));
      for (const [operation, body] of [['status',{}],['discover',repository('first')]]) {
        assert.equal((await api(guest,operation,body)).status,401);
      }
      assert.equal(requests.length,initial);
    } finally { await guest.close(); }
    await discover('first','0'.repeat(64));
    await notice.filter({hasText:/could not be verified|无法验证/}).waitFor();
    assert.equal((await api(page,'status')).body.listing,null);
    await discover('first');
    const query = panel.getByRole('searchbox');
    await query.waitFor();
    const loaded = requests.length;
    await query.fill('EDIT');
    assert.equal(await panel.locator('[data-package]:visible').count(),1);
    await selected('editor').getByRole('button').click();
    assert(await panel.locator('dialog').getByText(pin).isVisible());
    await screen('review');
    await confirm.press('Escape');
    await confirm.waitFor({state:'hidden'});
    assert.equal(requests.length, loaded);
    await selected('editor').getByRole('button').click();
    tamper = true;
    await confirm.click();
    await notice.filter({hasText:/could not be verified|无法验证/}).waitFor();
    assert.deepEqual(await installed(),[]);
    tamper = false;
    await query.fill('');
    const entered = Promise.withResolvers();
    const resume = Promise.withResolvers();
    pause = () => { entered.resolve(); return resume.promise; };
    await selected('preview').getByRole('button').click();
    try {
      await confirm.click();
      await Promise.race([entered.promise, page.waitForTimeout(15_000)]);
      assert.equal(requests.at(-1),'/first/preview/profile.toml');
      assert.equal((await api(page,'discover',repository('second'))).status,200);
    } finally {
      pause = undefined;
      resume.resolve();
    }
    await notice.filter({hasText:/changed or expired|已更改或过期/}).waitFor();
    assert.deepEqual(await installed(),[]);
    await discover('second');
    await query.waitFor();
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
    assert.equal((await api(page,'status')).body.listing,null);
    assert.deepEqual(await installed(),['editor','palette']);
    for (const name of ['editor','palette']) {
      await remove(name).click();
      await confirm.click();
      await remove(name).waitFor({state:'hidden'});
    }
    assert.deepEqual(await installed(),[]);
    assert.deepEqual(errors,[]);
    results.push({locale,width,height,colorScheme,guestStatus:401,explicitNetwork:true,localSearch:true,
      wrongKeyRejected:true,tamperSelected:0,switchedDuringDownload:true,staleSelected:0,
      installed:['editor','palette'],required:true,restartSource:null,removed:2});
  } finally {
    tamper = false;
    await context.close();
    await service.close();
  }
}

try {
  browser = await chromium.launch(launchBrowserOptions());
  await exercise('en',1440,900,'light');
  await exercise('zh-CN',390,844,'dark');
  await writeFile(join(report,'result.json'),JSON.stringify(results,null,2));
} finally {
  try { await browser?.close(); } finally {
    server.close();
    await closePaired();
  }
}
