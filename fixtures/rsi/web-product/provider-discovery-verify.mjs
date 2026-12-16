import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { connectWithLocalLaunch, launchBrowserOptions } from './workbench-browser.mjs';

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
  service = await startService({binary:paired.binary,assets:paired.assets,report,localWeb:true,deepseekKey:'fixture-list'});
  browser = await chromium.launch(launchBrowserOptions());
  const page = await browser.newPage({locale:'en',hasTouch:true,viewport:{width:1120,height:850}});
  page.setDefaultTimeout(6000);
  await connectWithLocalLaunch(page,service.launchUrl);
  await page.locator('[data-action="open-settings"]:visible').click();
  await page.locator('[data-settings-tab="models"]').click();
  await page.setViewportSize({width:390,height:844});
  const panel = page.locator('.rsi-settings-panel');
  const editor = page.locator('[data-section="provider-editor"]');
  const endpoint = editor.locator('#rsi-prov-endpoint');
  const slot = editor.locator('#rsi-prov-slot');
  const secret = editor.locator('#rsi-prov-secret');
  const discover = editor.locator('[data-action="discover-models"]');
  const model = index => editor.locator('#rsi-model-id-' + index);
  const context = index => editor.locator('#rsi-model-ctx-' + index);
  await endpoint.fill(origin + '/many');
  await context(0).fill('700K');
  await secret.fill('fixture-transient');
  await discover.click();
  const search = editor.getByRole('searchbox',{name:'Filter discovered models'});
  const candidates = editor.locator('[data-candidate-id]');
  const measure = async () => {
    const boxes = await editor.locator('button:visible,select:visible,input:visible').evaluateAll(elements => elements.map(el => {
      const box = (el.type === 'checkbox' ? el.parentElement : el).getBoundingClientRect();
      return {name:el.dataset.action || el.id || el.type,w:box.width,h:box.height};
    }));
    assert.deepEqual(boxes.filter(row => row.w < 44 || row.h < 44),[]);
    assert(await panel.evaluate(el => el.scrollWidth <= el.clientWidth));
    return Math.min(...boxes.map(row=>Math.min(row.w,row.h)));
  };
  await search.waitFor();
  assert.equal(await secret.inputValue(),'');
  assert.match(await candidates.first().textContent(),/1,048,576 context tokens/);
  await search.fill('absent');
  assert.equal(await candidates.count(),0);
  await editor.getByText(/No matching models/).waitFor();
  await search.clear();
  const initial = await candidates.count();
  assert(initial > 0 && initial < catalog.length);
  const more = editor.getByRole('button',{name:'Show more models'});
  await more.click();
  assert(await candidates.count() > initial);
  await candidates.first().click();
  assert.equal(await context(0).inputValue(),'700K');
  assert(await model(0).evaluate(el=>el===document.activeElement));
  await search.fill('MODEL-127');
  assert.equal(await candidates.count(),1);
  const minimum = await measure();
  await search.evaluate(el => el.scrollIntoView({block:'center'}));
  await page.screenshot({path:join(report,'discovery-390.png')});
  await candidates.first().click();
  assert.equal(await model(1).inputValue(),catalog.at(-1).id);
  assert.equal(await context(1).inputValue(),'1048576');
  assert(await model(1).evaluate(el => el === document.activeElement));
  await measure();
  await editor.locator('[data-action="remove-model-row-1"]').click();
  assert(await model(0).evaluate(el => el === document.activeElement));
  await editor.locator('[data-action="add-model-row"]').click();
  assert(await model(1).evaluate(el => el === document.activeElement));
  await endpoint.fill(origin + '/empty');
  assert.equal(await candidates.count(),0);
  await discover.click();
  await editor.getByText('No models returned. Add a model manually.').waitFor();
  await endpoint.fill(origin + '/fail');
  await discover.click();
  await editor.getByText(/Could not list models/).waitFor();
  await endpoint.fill(origin + '/hold');
  await discover.click();
  await waitUntil(() => pending,'held model listing');
  assert(await editor.locator('[data-action="save-provider"]').isEnabled());
  await endpoint.fill(origin + '/many');
  await discover.click();
  await search.waitFor();
  pending.end(JSON.stringify({data:[{id:'stale'}]}));
  await search.fill('127');
  await candidates.first().waitFor();
  assert.equal(await candidates.first().getAttribute('data-candidate-id'),'vendor/model-127');
  await slot.fill('other');
  assert.equal(await search.count(),0);
  await slot.fill('default');
  await discover.click();
  await search.waitFor();
  await page.locator('[data-settings-tab="general"]').click();
  await page.locator('[data-settings-tab="models"]').click();
  assert.equal(await search.count(),0);
  await discover.click();
  await search.waitFor();
  await page.locator('[data-action="add-provider"]').click();
  assert.equal(await search.count(),0);
  assert.equal(await candidates.count(),0);
  assert.equal(service.provider.requests.length,0);
  assert.deepEqual(calls,['/many/models','/empty/models','/fail/models','/hold/models','/many/models','/many/models','/many/models']);
  await writeFile(join(report,'discovery.json'),JSON.stringify({
    platform:process.platform,browser:browser.version(),total:catalog.length,initial,minimum,
    lastSearch:catalog.at(-1).id,manualLimitPreserved:true,staleDiscarded:true,focus:true,
    listingRequests:calls.length,providerTurns:service.provider.requests.length,
  }));
} finally {
  pending?.destroy();
  server.close();
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
