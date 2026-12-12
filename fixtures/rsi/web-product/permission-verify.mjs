import assert from 'node:assert/strict';
import {access, mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  connectWithLocalLaunch, isSessionSettled, launchBrowserOptions, protocols,
  registerWorkspace, rsiApi, waitForWorkbench,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
await mkdir(report, {recursive:true});
const errors = [];
const writes = [];
let browser, service, page;
const settings = '[data-action=open-settings]';
const setting = '#rsi-setting-display-default_permission';
const accessButton = '[data-action=permission-options]';
const permission = mode => `[data-permission-preset="${mode}"]`;

async function selected(tab, mode) {
  await tab.locator(`${accessButton}[data-permission="${mode}"]:enabled`).waitFor();
}

async function confirmDialog(tab, title, screenshot) {
  const dialog = tab.getByRole('dialog', {name:title, exact:true});
  await dialog.waitFor();
  assert(await dialog.evaluate(el => {
    const r = el.getBoundingClientRect();
    const note = el.querySelector('p').getBoundingClientRect();
    return r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight &&
      el.querySelector('h2').getBoundingClientRect().bottom <= note.top &&
      document.activeElement === el.querySelector('[value=cancel]') &&
      Array.from(el.querySelectorAll('button')).every(button => {
        const b = button.getBoundingClientRect();
        return b.top >= note.bottom && button.contains(document.elementFromPoint(b.x+b.width/2,b.y+b.height/2));
      });
  }), 'confirmation content and keyboard focus');
  await tab.screenshot({path:join(report,screenshot+'.png')});
  return dialog;
}

async function createFile(sessionId, name, allowed) {
  const result = await rsiApi(page,protocols.files,'files','create',2,'mutation',{
    target:sessionId,input:{path:name,kind:'file',content_base64:null,create_parents:false},
  });
  const exists = await access(join(service.workspace,name)).then(() => true, error => {
    if (error.code === 'ENOENT') return false;
    throw error;
  });
  assert.equal(result.status, allowed ? 200 : 422);
  if (allowed) assert.equal(result.body.body.path,name);
  else assert(result.rawText.includes('read_only'));
  assert.equal(exists,allowed);
  writes.push({name, status:result.status, exists});
}

try {
  service = await startService({binary:paired.binary,assets:paired.assets,report,localWeb:true,foregroundHost:true});
  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({locale:'en-US',viewport:{width:1440,height:900},reducedMotion:'reduce'});
  context.setDefaultTimeout(15_000);
  context.on('page', tab => tab.on('pageerror', error => errors.push(error.name)));
  page = await context.newPage();
  await connectWithLocalLaunch(page,service.launchUrl);
  const workspace = await registerWorkspace(page,service.workspace);
  await page.reload();
  await waitForWorkbench(page);
  await page.locator('[data-action=new-session]').click();
  const trigger = page.locator(accessButton);
  await trigger.waitFor();
  const initial = await trigger.getAttribute('data-permission');
  assert.equal(await page.locator('[data-permission-preset]').count(), 0);
  assert.equal(initial,'workspace-write');
  const second = await context.newPage();
  await second.goto(service.origin);
  await waitForWorkbench(second);
  await second.locator(settings).click();
  const other = second.locator(setting);
  await other.waitFor();
  assert.equal(await other.inputValue(),initial);

  await page.setViewportSize({width:390,height:844});
  await page.emulateMedia({colorScheme:'dark'});
  await trigger.press('Enter');
  const option = page.locator(permission('workspace-write'));
  await waitUntil(() => option.evaluate(el => document.activeElement === el),'current permission focused');
  await page.keyboard.press('End');
  await page.keyboard.press('Enter');
  const confirm = await confirmDialog(page,'Enable Full access?','current-confirm');
  await page.keyboard.press('Escape');
  await confirm.waitFor({state:'hidden'});
  await selected(page,initial);
  assert(await trigger.evaluate(el => document.activeElement === el));
  const prompt = page.locator('textarea[name=prompt]');
  await prompt.fill('/permission');
  const suggestion = page.locator('[data-trigger-kind=command]').filter({hasText:'/permission'});
  await suggestion.click();
  await page.locator(permission('read-only')).waitFor();
  await page.screenshot({path:join(report,'permission-menu.png')});
  await page.locator(permission('read-only')).click();
  await selected(page,'read-only');
  assert.equal(await prompt.inputValue(),'');
  await trigger.click();
  await page.locator(permission('workspace-write')).click();
  await selected(page,'workspace-write');
  await page.setViewportSize({width:1440,height:900});
  await page.emulateMedia({colorScheme:'light'});
  await page.locator(settings).click();
  const owner = page.locator(setting);
  assert.equal(await owner.inputValue(),initial);
  await owner.selectOption('danger-full-access');
  const future = await confirmDialog(page,'Enable Full access for new sessions?','future-confirm');
  await page.keyboard.press('Escape');
  await future.waitFor({state:'hidden'});
  assert.equal(await owner.inputValue(),initial);
  await owner.selectOption('read-only');
  await page.getByText('Default permission saved.',{exact:true}).waitFor();
  assert.equal(await owner.inputValue(),'read-only');
  await other.selectOption('danger-full-access');
  await second.locator('[data-action=confirm-full-access]').click();
  await second.getByText('The default changed elsewhere.',{exact:false}).waitFor();
  assert.equal(await other.inputValue(),'read-only');
  await second.screenshot({path:join(report,'conflict.png')});
  await second.close();
  await page.locator('[data-action=close-settings]').click();
  await selected(page,'workspace-write');
  await prompt.fill('Report readiness.');
  await page.locator('[data-action=send-prompt]').click();
  const current = page.locator('.rsi-session-item.is-active');
  await current.waitFor();
  const sessionId = await current.getAttribute('data-session-id');
  await waitUntil(() => isSessionSettled(page,sessionId),'published Session');
  await createFile(sessionId,'current.txt',true);
  await trigger.click();
  await page.locator(permission('read-only')).click();
  await selected(page,'read-only');
  await createFile(sessionId,'denied.txt',false);
  await trigger.click();
  await page.locator(permission('danger-full-access')).click();
  await page.locator('[data-action=confirm-full-access]').click();
  await selected(page,'danger-full-access');
  await page.locator('[data-action=new-session]').click();
  await selected(page,'read-only');
  await service.restart();
  await connectWithLocalLaunch(page,service.launchUrl);
  const group = page.locator(`[data-action=toggle-workspace][data-workspace-id="${workspace.id}"]`);
  if (await group.getAttribute('aria-expanded') === 'false') await group.click();
  await page.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
  await selected(page,'danger-full-access');
  const meter = page.locator('[data-context-meter]');
  if (await meter.getAttribute('aria-expanded') === 'false') await meter.click();
  await page.locator('[data-session-sandbox=danger-full-access]').waitFor();
  await page.screenshot({path:join(report,'restored.png')});
  await page.keyboard.press('Escape');
  await page.locator('[data-action=new-session]').click();
  await selected(page,'read-only');
  assert.deepEqual(errors,[]);
  await writeFile(join(report,'result.json'),JSON.stringify({
    platform:process.platform,browser:browser.version(),initial,restored:'danger-full-access',
    newSession:'read-only',cancelCurrent:true,cancelFuture:true,conflict:true,keyboard:true,writes,
  },null,2));
} catch (error) {
  if (page) await page.screenshot({path:join(report,'failed.png')}).catch(() => {});
  throw error;
} finally {
  await browser?.close();
  await service?.close();
  await closePaired();
}
