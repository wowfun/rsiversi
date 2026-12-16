import { replyToMcp } from './mcp-fixture.mjs';
import assert from 'node:assert/strict';
import { createHash, randomBytes } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { closePaired, paired } from './paired-env.mjs';
import { startService } from './service.mjs';
import { connectWithDeviceReceipt, launchBrowserOptions, protocols, rsiApi } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
await mkdir(report,{recursive:true});
let service, browser, phase = 'initialization', challenges = 0;
let toolRequests = 0;
const grants = new Map();
const provider = createServer(async (req,res) => {
  const url = new URL(req.url, origin);
  if (url.pathname === '/mcp') {
    if (req.headers.authorization !== 'Bearer fixture-credential') return res.writeHead(401).end();
    toolRequests++;
    return replyToMcp(req,res);
  }
  const query = url.searchParams;
  if (req.method === 'GET' && url.pathname === '/authorize') {
    const callback = new URL(query.get('redirect_uri'));
    assert(callback.hostname === '127.0.0.1' && callback.port && callback.pathname === '/oauth/mcp-notes');
    assert(query.get('response_type') === 'code' && query.get('client_id') === 'public-connector');
    assert(query.get('resource') === origin + '/mcp' && query.get('scope') === 'read');
    assert(query.get('code_challenge_method') === 'S256');
    const code = randomBytes(18).toString('hex');
    grants.set(code,{challenge:query.get('code_challenge'),redirect:callback.href});
    callback.searchParams.set('state',query.get('state'));
    callback.searchParams.set('code',code);
    res.writeHead(302, { location:callback.href });
    return res.end();
  }
  if (req.method === 'POST' && url.pathname === '/token') {
    const body = [];
    for await (const chunk of req) body.push(chunk);
    const form = new URLSearchParams(Buffer.concat(body).toString('utf8'));
    const previous = grants.get(form.get('code'));
    assert(previous && form.get('grant_type') === 'authorization_code');
    assert(form.get('redirect_uri') === previous.redirect);
    assert(form.get('client_id') === 'public-connector' && form.get('resource') === origin + '/mcp');
    assert(createHash('sha256').update(form.get('code_verifier')).digest('base64url') === previous.challenge);
    grants.delete(form.get('code'));
    challenges++;
    res.writeHead(200,{'content-type':'application/json'});
    return res.end(JSON.stringify({access_token:'fixture-credential', token_type:'Bearer',refresh_token:'not-for-storage'}));
  }
  res.writeHead(404).end();
});
await new Promise(resolve => provider.listen(0,'127.0.0.1',resolve));
const origin = 'http://127.0.0.1:' + provider.address().port;
const credential = {owner:'rsi.mcp',slot:'connector-notes'};
const server = {id:'notes',enabled:true,tools:[],transport:{kind:'streamable_http',url:origin+'/mcp',credential,
  oauth:{authorization_endpoint:origin+'/authorize',token_endpoint:origin+'/token',client_id:'public-connector',scope:'read'}}};
const rpc = (page,name,input) => rsiApi(page,protocols.configuration,'mcp-configuration',name,1,
  ['oauth-wait','credential-status'].includes(name)?'read':'mutation',input);
const state = async page => {
  const result = await rpc(page,'credential-status',{server:'notes', reference:credential});
  assert.equal(result.status,200);
  return result.body.availability.kind;
};

async function registered(name) {
  const receipt = service.register(name);
  const page = await browser.newPage({locale:'en',viewport:{width:1280,height:850},ignoreHTTPSErrors:true});
  page.setDefaultTimeout(15_000);
  await connectWithDeviceReceipt(page,service.origin,receipt);
  return {page,id:receipt.id};
}

async function closed(location) {
  const url = new URL(location);
  const callback = url.searchParams.get('redirect_uri');
  let status;
  for (let i=0;i<30;i++) {
    try { status = (await fetch(callback, {signal:AbortSignal.timeout(500)})).status; }
    catch (error) { if (error.cause?.code === 'ECONNREFUSED') return; status = error.name; }
    await new Promise(resolve => setTimeout(resolve,100));
  }
  phase += ' callback ' + status;
  throw Error('The cancelled callback listener stayed open');
}
async function open(page) {
  await page.locator('[data-action=open-plugins]').click();
  await page.locator('[data-plugin-tab=connectors]').click();
  await page.locator('.rsi-connector summary').click();
  return page.locator('.rsi-connector');
}
async function begin(row) {
  await row.getByRole('button',{name:/^(Connect|Reconnect)$/}).click();
  return row.getByRole('link').getAttribute('href');
}

try {
  service = await startService({binary:paired.binary,assets:paired.assets,report});
  browser = await chromium.launch(launchBrowserOptions());
  const editor = await registered('Laptop');
  const viewer = await registered('Office');
  const {page} = editor;
  const read = () => rsiApi(page,protocols.settings,'settings','read',1,'read',{namespace:'rsi.mcp'});
  const snapshot = await read();
  assert.equal(snapshot.status,200);
  const {scope_id,revision} = snapshot.body;
  const saved = await rsiApi(page,protocols.settings,'settings','set_fields',2,'mutation',
    {namespace:'rsi.mcp', expected:{scope_id,revision},fields:{servers:[server]}});
  assert.equal(saved.status,200);
  assert.equal(await state(page),'missing');

  phase = 'device and nonce binding';
  const request = {server:'notes',request_nonce:randomBytes(16).toString('hex')};
  const started = await rpc(page,'oauth-start',request);
  assert.equal(started.status,200);
  assert.equal((await rpc(viewer.page,'oauth-cancel',request)).status,401);
  assert.equal((await rpc(viewer.page,'oauth-wait',request)).status,401);
  assert.equal((await rpc(page,'oauth-cancel',{...request,request_nonce:'0'.repeat(32)})).status,401);
  assert.equal((await rpc(page,'oauth-cancel',request)).body.status,'cancelled');
  await closed(started.body.authorization_url);

  async function moveDuring(button) {
    await button.evaluate(trigger => {
      trigger.focus();
      trigger.click();
      document.querySelector('[data-plugin-tab=installed]').focus();
    });
  }
  function stillOnTab(view) {
    return view.locator('[data-plugin-tab=installed]').evaluate(tab => tab === document.activeElement);
  }

  const row = await open(page);
  phase = 'leaving the account while connecting';
  await moveDuring(row.getByRole('button',{name:'Connect',exact:true}));
  const cancelled = await row.getByRole('link').getAttribute('href');
  assert(await stillOnTab(page));
  phase = 'browser cancellation';
  await row.getByRole('button',{name:'Cancel'}).click();
  await row.getByText('Connection cancelled.').waitFor();
  await closed(cancelled);
  assert.equal(await state(page),'missing');

  phase = 'collapsing the account';
  const collapsed = await begin(row);
  await row.locator('summary').click();
  await closed(collapsed);
  assert.equal(await row.locator('a').count(),0);
  await row.locator('summary').click();

  phase = 'editing the selected server';
  const beforeEdit = await begin(row);
  const target = page.locator('[data-server="notes"]');
  const edit = target.getByRole('button',{name:'Edit',exact:true});
  await edit.click();
  await closed(beforeEdit);
  await page.locator('#rsi-plugins-connectors form').getByRole('button',{name:'Cancel'}).click();
  assert(await edit.evaluate(button => document.activeElement === button));
  await row.locator('summary').click();
  phase = 'leaving connectors';
  const abandoned = await begin(row);
  phase = 'moving focus past a pending authorization';
  await page.locator('[data-plugin-tab=connectors]').press('Home');
  const installed = page.locator('[data-plugin-tab=installed]');
  assert(await installed.evaluate(button => document.activeElement === button));
  assert(await row.getByRole('link').isVisible());
  phase = 'activating a different plugin tab';
  await installed.press('Enter');
  await closed(abandoned);
  assert.equal(await state(page),'missing');
  await page.locator('[data-plugin-tab=connectors]').click();
  await row.locator('summary').click();

  phase = 'loopback binding';
  const link = new URL(await begin(row));
  const callback = new URL(link.searchParams.get('redirect_uri'));
  callback.searchParams.append('state','wrong');
  callback.searchParams.append('code','ignored');
  assert.equal((await fetch(callback)).status,400);
  callback.searchParams.set('state',link.searchParams.get('state'));
  callback.searchParams.append('state',link.searchParams.get('state'));
  assert.equal((await fetch(callback)).status,400);
  assert.equal(challenges,0);
  await page.screenshot({path:join(report,'waiting.png')});
  phase = 'PKCE';
  const [tab] = await Promise.all([page.context().waitForEvent('page'),row.getByRole('link').click()]);
  await tab.getByText(/Return to RSIversi/).waitFor();
  assert(!new URL(tab.url()).search);
  await tab.close();
  await row.getByText(/^Connected\./).waitFor();
  assert.equal(challenges,1);
  assert.equal(await state(page),'configured');
  await closed(link);
  phase = 'targeted tool verification';
  assert.equal(toolRequests,0);
  const refresh = row.getByRole('button',{name:'Refresh tools'});
  await refresh.click();
  await row.getByText('Tools refreshed.').waitFor();
  assert(toolRequests > 0);
  assert(await refresh.evaluate(button => document.activeElement === button));
  await page.screenshot({path:join(report,'connected.png')});
  assert(!(await read()).rawText.includes('fixture-credential'));

  phase = 'grant revocation';
  const interrupted = await begin(row);
  phase = 'grant lookup';
  const grants = JSON.parse(service.run(['run','devices','configuration','list']).stdout);
  phase = 'grant removal';
  assert(grants.devices.includes(editor.id));
  const removed = JSON.parse(service.run(['run','devices','configuration','revoke',editor.id,grants.revision]).stdout);
  assert(!removed.devices.includes(editor.id));
  phase = 'revoked grant status';
  const access = await rpc(page,'credential-status',{server:'notes',reference:credential});
  assert.equal(access.status,401);
  phase = 'grant cancellation';
  await closed(interrupted);
  phase = 'grant notice';
  await row.getByText(/Access was revoked/).waitFor();
  phase = 'viewer state';
  assert.equal(await state(viewer.page),'configured');

  phase = 'device revocation';
  const other = await registered('Revoked browser');
  const pending = await rpc(other.page,'oauth-start',{server:'notes',request_nonce:randomBytes(16).toString('hex')});
  assert.equal(pending.status,200);
  service.run(['run','devices','revoke',other.id]);
  await closed(pending.body.authorization_url);
  assert.equal(challenges,1);

  phase = 'reopened credential removal';
  await service.restart();
  const next = await registered('Reopened');
  assert.equal(await state(next.page),'configured');
  const original = await rsiApi(next.page,protocols.settings,'settings','read',1,'read',{namespace:'rsi.mcp'});
  const {enabled, ...inactive} = server;
  assert(enabled);
  assert.equal((await rsiApi(next.page,protocols.settings,'settings','set_fields',2,'mutation', {
    namespace:'rsi.mcp', expected:{scope_id:original.body.scope_id, revision:original.body.revision},
    fields:{servers:[inactive]},
  })).status,200);
  const after = await open(next.page);
  await after.getByRole('button',{name:'Disconnect'}).waitFor();
  assert.equal(await after.getByRole('button',{name:'Refresh tools'}).count(),0);
  await after.getByRole('button',{name:'Disconnect'}).click();
  phase = 'leaving the account while removing a credential';
  await moveDuring(after.getByRole('button',{name:'Remove credential'}));
  await after.getByText('No saved credential').waitFor();
  assert(await stillOnTab(next.page));
  assert.equal(await state(next.page),'missing');
  await writeFile(join(report,'result.json'),JSON.stringify({platform:process.platform,deviceBound:true,
    nonceBound:true,invalidState:400,duplicateState:400,pkceExchanges:challenges,explicitCancel:true,explicitEnable:true,editCancelled:true,collapseCancelled:true,focusKeptAuthorization:true,accountFocusPreserved:true,exitCancelled:true,credentialedToolRequests:toolRequests,
    grantRevoked:true,deviceRevoked:true,oldGrantPreserved:true,reopened:true,disconnected:true}));
} catch (error) {
  throw Error('Connector check failed in ' + phase + ' (' + error.name + (Number.isInteger(error.actual)?' status '+error.actual:'') + ')');
} finally {
  provider.close();
  try { await browser?.close(); } finally {
    try { await service?.close(); } finally { await closePaired(); }
  }
}
