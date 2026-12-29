import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { connectWithLocalLaunch, launchWorkbenchBrowser, protocols, rsiApi, writeBrowserResult } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report);
await mkdir(report,{recursive:true});
let service, browser, pending;
const calls = [];
const catalog = Array.from({length:128}, (_,index) => ({
  id:index === 0 ? 'deepseek-flash' : 'vendor/model-' + index, context_window_tokens:1_048_576, max_output_tokens:2048,
}));
const server = createServer((request,response) => {
  assert.equal(request.method,'GET');
  assert(request.headers.authorization === 'Bearer fixture-list' || request.headers.authorization === 'Bearer fixture-transient');
  calls.push(request.url);
  const send = data => response.writeHead(200,{'Content-Type':'application/json'}).end(JSON.stringify({data}));
  if (request.url === '/hold/models') pending = response;
  else if (request.url === '/empty/models') send([]);
  else if (request.url === '/fail/models') response.writeHead(503).end();
  else { assert.equal(request.url,'/many/models'); send(catalog); }
});
try {
  await new Promise(resolve => server.listen(0,'127.0.0.1',resolve));
  const origin = 'http://127.0.0.1:' + server.address().port;
  service = await startService({binary:paired.binary,assets:paired.assets,report,localWeb:true,deepseekKey:'fixture-list',
    async configure({config}) {
      await writeFile(join(config, 'settings.json'), '{}');
      await writeFile(join(config, 'host-profiles/fixture/host.profile.toml'), 'format = 1\nsteps = []\n');
    },
  });
  browser = await launchWorkbenchBrowser();
  const page = await browser.newPage({locale:'en',hasTouch:true,viewport:{width:1120,height:850}});
  page.setDefaultTimeout(6000);
  await connectWithLocalLaunch(page,service.launchUrl);
  const welcome = page.getByRole('dialog',{name:'Welcome to RSIversi'});
  await welcome.locator('h2:focus').waitFor();
  await page.screenshot({path:join(report,'first-run.png')});
  await welcome.getByRole('button',{name:'Set up a model'}).click();
  assert.equal(await welcome.count(),0);
  await page.locator('[data-settings-tab="models"][aria-selected="true"]').waitFor();
  await page.setViewportSize({width:390,height:844});
  const panel = page.locator('.rsi-settings-panel');
  const editor = page.locator('[data-section="provider-editor"]');
  const advToggle = editor.locator('.rsi-models-fold-toggle', {hasText:'Advanced settings'});
  await advToggle.click();
  const endpoint = editor.locator('#rsi-prov-endpoint');
  const slot = editor.locator('#rsi-prov-slot');
  const discover = editor.locator('[data-action="discover-models"]');
  const secret = editor.locator('#rsi-prov-secret');
  const model = index => editor.locator('#rsi-model-id-' + index);
  const context = index => editor.locator('#rsi-model-ctx-' + index);
  await discover.waitFor();
  assert.match(await secret.getAttribute('placeholder'), /DEEPSEEK_API_KEY/);
  const named = await rsiApi(page,protocols.configuration,'provider-credentials','set',3,'mutation',
    {provider:'deepseek',slot:'named',secret:'fixture-list'});
  assert.equal(named.status,200);
  await slot.fill('empty');
  assert(await discover.isHidden(), 'An unchecked slot must not inherit discovery from the previous key');
  await slot.press('Tab');
  await editor.locator('#rsi-prov-key-hint').filter({hasText:'empty'}).waitFor();
  assert(await discover.isHidden());
  assert.doesNotMatch(await secret.getAttribute('placeholder'), /DEEPSEEK_API_KEY/);
  const help = editor.getByRole('button',{name:'Authentication details'});
  await help.scrollIntoViewIfNeeded();
  const box = await help.boundingBox();
  assert(box.width >= 44 && box.height >= 44);
  const keyLabel = await editor.locator('label[for="rsi-prov-secret"]').boundingBox();
  assert(box.x >= keyLabel.x + keyLabel.width && box.x - keyLabel.x - keyLabel.width <= 16,
    'authentication help is next to its label');
  assert(Math.abs(box.y + box.height/2 - keyLabel.y - keyLabel.height/2) <= 1,
    'the key label and help target share a line');
  await page.touchscreen.tap(box.x + box.width/2, box.y + box.height - 2);
  const tip = editor.getByRole('tooltip');
  assert(await tip.isVisible(), 'the entire authentication help target is clear of the key field');
  assert.match(await tip.innerText(), /“empty”/);
  await help.tap();
  assert(await tip.isHidden());
  await slot.fill('named');
  await slot.press('Tab');
  await editor.locator('[data-action="replace-credential"]').waitFor();
  assert(await discover.isVisible(), 'A stored named key enables discovery on first setup');
  await slot.fill('empty');
  assert(await discover.isHidden());
  await secret.fill('fixture-transient');
  assert(await discover.isVisible());
  await secret.fill('   ');
  assert(await discover.isHidden());
  await secret.clear();
  await slot.fill('default');
  assert(await discover.isVisible());
  assert.deepEqual(calls,[]);
  await endpoint.fill(origin + '/many');

  // Folded row starts without mounted advanced controls; expand row 0 to tune context limit.
  assert.equal(await editor.locator('#rsi-model-img-0').count(), 0);
  await editor.locator('[data-action="toggle-model-row-0"]').click();
  await context(0).fill('700K');

  // Replace stored key (when present) or enter a transient key over env auth and fetch available models.
  const replaceCredential = editor.locator('[data-action="replace-credential"]');
  if (await replaceCredential.isVisible()) await replaceCredential.click();
  assert.deepEqual(await secret.evaluate(input => {
    const style = getComputedStyle(input);
    const stroke = parseFloat(style.getPropertyValue('--rsi-hairline-width'));
    return [style.paddingInlineStart,style.paddingInlineEnd].map(size => parseFloat(size) - stroke);
  }),[10,10], 'Keep the text inset inside the touch field outline');
  await secret.fill('fixture-transient');
  await discover.click();

  const fetchDialog = page.locator('dialog.rsi-models-dialog.is-fetch[open]');
  await fetchDialog.waitFor();
  const search = fetchDialog.getByRole('searchbox',{name:'Search models'});
  const candidates = fetchDialog.locator('[data-candidate-id]:visible');
  const adopt = fetchDialog.locator('[data-action="adopt-discovered-models"]');

  const measure = async (scope = editor) => {
    const boxes = await scope.locator('button:visible,select:visible,input:visible').evaluateAll(elements => elements.map(el => {
      const box = (el.type === 'checkbox' ? el.parentElement : el).getBoundingClientRect();
      return {name:el.dataset.action || el.id || el.type,w:box.width,h:box.height};
    }));
    assert.deepEqual(boxes.filter(row => row.w < 44 || row.h < 44),[]);
    assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth));
    return Math.min(...boxes.map(row=>Math.min(row.w,row.h)));
  };

  assert.equal(await secret.inputValue(),'fixture-transient');
  const initial = await candidates.count();
  assert.equal(initial, catalog.length);
  await search.fill('absent');
  assert.equal(await candidates.count(),0);
  await fetchDialog.getByText(/No matching models/).waitFor();
  await search.clear();
  await search.fill('MODEL-127');
  assert.equal(await candidates.count(),1);
  const minimum = await measure(fetchDialog);
  await page.screenshot({path:join(report,'discovery-390.png')});
  await candidates.first().click();
  await adopt.click();
  await fetchDialog.waitFor({state:'detached'});

  // Existing rows 0..1 preserved (including tuned 700K limit on row 0); newly picked model added at row 2.
  assert.equal(await context(0).inputValue(),'700K');
  await editor.locator('[data-action="toggle-model-row-2"]').click();
  assert.equal(await model(2).inputValue(),catalog.at(-1).id);
  assert.equal(await context(2).inputValue(),'1048576');
  await measure();

  // Verify reasoning & retry controls meet >=44px touch targets with zero overflow at 390px.
  await editor.locator('[data-model-reasoning-switch="0"]').click();
  const optionsMinimum = await measure();
  await page.screenshot({path:join(report,'discovery-options-390.png')});
  await editor.locator('[data-action="toggle-model-row-0"]').click();

  await editor.locator('#rsi-retry-mode').selectOption('custom');
  const retryMinimum = await measure();
  await editor.locator('#rsi-retry-mode').scrollIntoViewIfNeeded();
  await page.screenshot({path:join(report,'discovery-retry-390.png')});
  await editor.locator('#rsi-retry-mode').selectOption('inherit');

  await editor.locator('[data-action="remove-model-row-2"]').click();
  await editor.locator('[data-action="add-model-row"]').click();
  assert(await model(2).evaluate(el => el === document.activeElement));

  await endpoint.fill(origin + '/empty');
  await discover.click();
  await editor.getByText('The provider listed no models. Add them by hand.').waitFor();
  await endpoint.fill(origin + '/fail');
  await discover.click();
  await editor.getByText(/Could not list models/).waitFor();
  await endpoint.fill(origin + '/hold');
  await discover.click();
  await waitUntil(() => pending,'held model listing');
  assert(await editor.locator('[data-action="save-provider"]').isEnabled());
  await endpoint.fill(origin + '/many');
  await discover.click();
  await fetchDialog.waitFor();
  pending.end(JSON.stringify({data:[{id:'stale'}]}));
  await search.fill('127');
  await candidates.first().waitFor();
  assert.equal(await candidates.first().getAttribute('data-candidate-id'),'vendor/model-127');
  const firstCandidateCheckbox = candidates.first().locator('input[type="checkbox"]');
  await firstCandidateCheckbox.focus();
  await firstCandidateCheckbox.click();
  assert(await firstCandidateCheckbox.evaluate(el => el === document.activeElement), 'toggling a candidate must preserve keyboard focus');
  const staleAdopt = await adopt.elementHandle();
  await page.keyboard.press('Escape');
  await fetchDialog.waitFor({state:'detached'});
  assert(await discover.evaluate(el => el === document.activeElement), 'closing the chooser must return focus to Discover');
  const blank = await model(2).elementHandle();
  await staleAdopt.evaluate(button => button.click());
  assert(await blank.evaluate(input => input.isConnected && !input.value), 'dismissed picks must not replace an unfinished draft');
  await staleAdopt.dispose();
  await blank.dispose();

  await slot.fill('other');
  await slot.fill('default');
  await discover.click();
  await fetchDialog.waitFor();
  assert(await search.evaluate(el => el === document.activeElement), 'opening the chooser must focus search');
  await search.fill('127');
  await fetchDialog.getByRole('button',{name:'Select all',exact:true}).click();
  assert(await firstCandidateCheckbox.isChecked());
  await fetchDialog.getByRole('button',{name:'Deselect all',exact:true}).click();
  assert(!await firstCandidateCheckbox.isChecked());
  await search.clear();
  assert(await candidates.first().locator('input').isChecked(), 'hidden checked rows stay selected');
  await page.keyboard.press('Escape');
  await fetchDialog.waitFor({state:'detached'});
  assert(await discover.evaluate(el => el === document.activeElement), 'dismissing the chooser must restore Discover focus');
  await page.locator('[data-settings-tab="general"]').click();
  await page.locator('[data-settings-tab="models"]').click();
  assert.equal(await fetchDialog.count(),0);
  assert.equal(service.provider.requests.length,0);
  assert.deepEqual(calls,['/many/models','/empty/models','/fail/models','/hold/models','/many/models','/many/models']);
  await writeBrowserResult(join(report,'discovery.json'), browser, {
    platform:process.platform,total:catalog.length,initial,minimum,optionsMinimum,retryMinimum,
    lastSearch:catalog.at(-1).id,manualLimitPreserved:true,staleDiscarded:true,focus:true,
    listingRequests:calls.length,providerTurns:service.provider.requests.length,
  });
} finally {
  pending?.destroy();
  server.close();
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
