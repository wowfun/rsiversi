import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { liveFixture } from './live-fixture.mjs';
import { closePaired, paired } from './paired-env.mjs';
import { startService } from './service.mjs';
import { connectWithLocalLaunch, fixtureDefaultWorkspace, launchBrowserOptions, protocols, rsiApi } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
const live = process.argv.includes('--live');
let fixture, service, browser, endpoint, server;
const calls = [];
const results = [];
const credential = 'fixture-account';
async function initialize() {
  if (live) {
    fixture = await liveFixture({localWeb:true});
    service = fixture.service;
    endpoint = 'https://api.deepseek.com';
  } else {
    await mkdir(report,{recursive:true});
    server = createServer((req,res) => {
      assert(req.headers.authorization === 'Bearer ' + credential);
      assert.equal(req.method,'GET');
      calls.push(req.url);
      const [status,body] = {
        '/saved/user/balance':[200,{is_available:false,balance_infos:[{currency:'CNY',total_balance:'0.00'}]}],
        '/denied/user/balance':[401,{}],
        '/broken/user/balance':[503,{}],
      }[req.url] ?? [404,{}];
      res.writeHead(status,{'content-type':'application/json'});
      res.end(JSON.stringify(body));
    });
    await new Promise(resolve => server.listen(0,'127.0.0.1',resolve));
    endpoint = 'http://127.0.0.1:' + server.address().port;
    service = await startService({binary:paired.binary,assets:paired.assets,report,localWeb:true,defaultWorkspace:true,deepseekKey:credential});
  }
}
function provider(name, family='deepseek') {
  return {provider:family,config:{
    deployment:name,endpoint:live ? endpoint : endpoint + '/' + name,
    credential:{owner:'rsi.ai.provider.' + family,slot:'default'},
    ...(family === 'deepseek' ? {protocol:'chat-completions'} : {path:'/v1/chat/completions',allow_image_input:false}),
    language_models:{'account-fixture':{context_window_tokens:128000,default_output_reserve_tokens:4096,max_output_reserve_tokens:8192}},
  }};
}
try {
  await initialize();
  browser = await chromium.launch(launchBrowserOptions());
  const page = await browser.newPage({locale:'en',viewport:{width:1180,height:860}});
  const statusSizes = [];
  page.on('websocket', socket => socket.on('framesent', ({payload}) => {
    if (typeof payload === 'string' && payload.startsWith('01:') && payload.includes('/provider-credentials/status/3/read\n')) {
      statusSizes.push(JSON.parse(payload.slice(payload.indexOf('\n') + 1)).length);
    }
  }));
  await connectWithLocalLaunch(page,service.launchUrl);
  if (!live) {
    await fixtureDefaultWorkspace(page,service.home);
    await page.locator('textarea[name="prompt"]').fill("FIXTURE_QUOTA_FAILURE");
    await page.locator('[data-action="send-prompt"]').click();
    const notice = page.locator('[data-slot="shell.quota-notice"]');
    await notice.waitFor();
    assert.match(await notice.innerText(),/Check your provider quota/);
    assert.equal(service.provider.requests.length,1);
    assert.equal(calls.length,0);
    await page.screenshot({path:join(report,'quota-notice.png')});
    await notice.locator('[data-action="dismiss-quota"]').click();
    await notice.waitFor({state:'detached'});
    const outcome = page.locator('.rsi-turn-outcome').filter({hasText:'Check your provider quota'});
    await outcome.waitFor();
    const session = page.locator('.rsi-session-item').filter({hasText:"FIXTURE_QUOTA_FAILURE"});
    await session.waitFor();
    await page.locator('[data-action="new-session"]:visible').click();
    await outcome.waitFor({state:"detached"});
    await session.click();
    await outcome.waitFor();
    assert.equal(await notice.count(),0);
    assert.equal(service.provider.requests.length,1);
    results.push({name:"fixture",kind:"quota-turn",reopened:true,attempts:1});
  }
  const read = () => rsiApi(page,protocols.configuration,'providers','read',1,'read',{});
  const initial = await read();
  assert.equal(initial.status,200);
  const deployments = [provider('saved')];
  if (!live) deployments.push(provider('denied'),provider('broken'),provider('other','openai-compatible'));
  const original = initial.body.desired_revision;
  const seeded = await rsiApi(page,protocols.configuration,'providers','replace',1,'mutation',{
    expected_revision:original,deployments,
  });
  assert.equal(seeded.status,200);
  const stale = await rsiApi(page,protocols.configuration,'providers','quota',1,'read',{
    expected_revision:original,deployment:'saved',
  });
  assert.notEqual(stale.status,200);
  await page.locator('[data-action="open-settings"]:visible').click();
  await page.locator('[data-settings-tab="models"]').click();
  const check = async (name,kind,pattern) => {
    const card = page.locator('[data-deployment="' + name + '"] .rsi-provider-quota');
    await card.getByRole('button').click();
    await card.getByRole('status').filter({hasText:pattern}).waitFor({timeout:40_000});
    results.push({name,kind});
  };
  await page.locator('[data-action="check-quota"]').first().waitFor();
  assert.equal(calls.length,0);
  assert.deepEqual(statusSizes,[live ? 1 : 2]);
  if (live) {
    await check('saved','available',/^(Balance|Insufficient funds) · -?\d+(\.\d+)? (USD|CNY)/);
  } else {
    await check('saved','zero',/^Insufficient funds · 0\.00 CNY$/);
    await check('denied','expired',/rejected/);
    await check('broken','unavailable',/unavailable/);
    await check('other','unsupported',/aren’t supported/);
    assert.deepEqual(calls,['/saved/user/balance','/denied/user/balance','/broken/user/balance']);
    await page.screenshot({path:join(report,'balances.png')});
    await page.setViewportSize({width:390,height:844});
    await page.locator('[data-deployment=other] .rsi-provider-quota').scrollIntoViewIfNeeded();
    assert(await page.locator('.rsi-provider-quota').evaluateAll(rows => rows.every(el => el.scrollWidth <= el.clientWidth)));
    await page.screenshot({path:join(report,'compact.png')});
  }
  const after = await read();
  assert.equal(after.body.desired_revision,seeded.body.desired_revision);
  await writeFile(join(report,'result.json'),JSON.stringify({live,results,stale:stale.status,revisionUnchanged:true,statusSizes}));
} catch (error) {
  if (live) throw new Error('Live balance check failed after ' + results.length + ' completed observations');
  throw error;
} finally {
  try { await browser?.close(); } finally {
    server?.close();
    try { if (fixture) await fixture.close(); else await service?.close(); }
    finally { await closePaired(); }
  }
}
