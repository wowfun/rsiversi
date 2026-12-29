import assert from 'node:assert/strict';
import {createServer} from 'node:http';
import {once} from 'node:events';
import {createRequire} from 'node:module';
import test from 'node:test';
import {launchBrowserOptions, protocols, rsiApi} from '../web-product/workbench-browser.mjs';
import {totals} from './ceremony-collector.mjs';
import {referenceGateway} from './shell-process.mjs';
import {observeBrowserOperations, readBrowserCalls} from './browser-operations.mjs';

const {chromium} = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('browser intervals isolate document, child frame and dedicated worker calls', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  await observeBrowserOperations(page);
  await page.route('https://benchmark.invalid/', route => route.fulfill({
    contentType:'text/html', body:'<iframe src="https://child.invalid/"></iframe>',
  }));
  await page.route('https://child.invalid/', route => route.fulfill({
    contentType:'text/html', body:'<script>new TextEncoder().encode("child")</script>',
  }));
  await page.goto('https://benchmark.invalid/');
  const created = page.waitForEvent('worker');
  await page.evaluate(() => {
    const script = new Blob(['JSON.parse("1");self.postMessage(1);self.onmessage = () => {}'], {type:'text/javascript'});
    window.worker = new Worker(URL.createObjectURL(script));
    return new Promise(resolve => {window.worker.onmessage = () => resolve();});
  });
  const worker = await created;
  const initial = await readBrowserCalls(page);
  assert.equal(initial.frames.length, 1);
  assert.equal(initial.frames[0]['TextEncoder.encode'], 1);
  assert.equal(initial.document['TextEncoder.encode'], 0);
  assert.equal(initial.workers[0]['Storage.setItem'], null);
  assert.equal(initial.workers[0]["JSON.parse"], 1);

  for (const realm of [page, page.frames()[1], worker]) {
    assert.deepEqual(await realm.evaluate(async () => {
      const valid = await new Response('42').json();
      const invalid = await new Response('!').json().catch(error => error.name);
      const decode = Response.prototype.json;
      Response.prototype.json = function () { return this.text().then(JSON.parse); };
      try { return [valid, invalid, await new Response('true').json()]; }
      finally { Response.prototype.json = decode; }
    }), [42,'SyntaxError',true]);
  }
  const bodyReads = await readBrowserCalls(page);
  for (const calls of [bodyReads.document, ...bodyReads.frames, ...bodyReads.workers]) {
    assert.equal(calls['Response.json'], 2);
    assert.equal(calls['JSON.parse'], 1);
  }
  assert.equal(totals([{browser:[bodyReads], hosts:{}}]).serialization.count, 9);

  assert.equal(await page.evaluate(() => JSON.parse(JSON.stringify('界'))), '界');
  assert.equal(await page.frames()[1].evaluate(() => atob(btoa('roundtrip'))), 'roundtrip');
  assert.equal(await worker.evaluate(() => decodeURIComponent(encodeURIComponent('文'))), '文');
  assert(await page.evaluate(async () => {
    const part = new Uint8Array(32).subarray(8, 13);
    await crypto.subtle.digest('SHA-256', part);
    const key = await crypto.subtle.importKey('raw', new Uint8Array(16),
      {name:'HMAC', hash:'SHA-256'}, false, ['sign','verify']);
    const signature = await crypto.subtle.sign('HMAC', key, part);
    if (!await crypto.subtle.verify('HMAC', key, signature, part)) return false;
    return navigator.locks.request('probe', held => navigator.locks.request('probe',
      {ifAvailable:true}, refused => !!held && refused === null));
  }));
  await page.frames()[1].evaluate(() => crypto.subtle.digest('SHA-256', new ArrayBuffer(7)));
  await worker.evaluate(() => crypto.subtle.digest('SHA-256', new DataView(new ArrayBuffer(11), 2, 3)));
  await page.evaluate(async () => {
    const db = await new Promise(resolve => {
      const open = indexedDB.open("probe");
      open.onupgradeneeded = () => open.result.createObjectStore("messages");
      open.onsuccess = () => resolve(open.result);
    });
    db.transaction("messages").objectStore("messages").get("none");
    db.close();
  });
  const {document, frames: [frame], workers: [calls]} = await readBrowserCalls(page);
  assert.deepEqual([document, frame, calls].map(r => r['SubtleCrypto.digest']), [1, 1, 1]);
  assert.deepEqual([document, frame, calls].map(r => r['SubtleCrypto.digestBytes']), [5, 7, 3]);
  assert.equal(document['SubtleCrypto.verify'], 1);
  assert.equal(document["IDBDatabase.transaction"], 1);
  assert.equal(document['LockManager.request'], 2);
  assert.equal(document['LockManager.acquired'], 1);
  assert.equal(document['JSON.stringify'], 1);
  assert.equal(document['JSON.parse'], 1);
  assert.equal(document.atob, 0);
  assert.equal(frame.atob, 1);
  assert.equal(frame.btoa, 1);
  assert.equal(frame['TextEncoder.encode'], 0);
  assert.equal(frame.encodeURIComponent, 0);
  assert.equal(calls.encodeURIComponent, 1);
  assert.equal(calls.decodeURIComponent, 1);
  const empty = await readBrowserCalls(page);
  for (const interval of [empty.document, ...empty.frames, ...empty.workers]) {
    assert(Object.values(interval).every(value => value === 0 || value === null));
  }

  await page.evaluate(async () => {
    const held = Promise.withResolvers();
    const release = Promise.withResolvers();
    window.release = release.resolve;
    window.holding = navigator.locks.request('probe', () => {
      held.resolve();
      return release.promise;
    });
    await held.promise;
    window.queued = navigator.locks.request('probe', lock => lock.name);
  });
  const waiting = (await readBrowserCalls(page)).document;
  assert.equal(waiting['LockManager.request'], 2);
  assert.equal(waiting['LockManager.acquired'], 1);
  assert.equal(await page.evaluate(async () => {
    window.release();
    await window.holding;
    return window.queued;
  }), 'probe');
  const granted = (await readBrowserCalls(page)).document;
  assert.equal(granted['LockManager.request'], 0);
  assert.equal(granted['LockManager.acquired'], 1);

  const closed = worker.waitForEvent('close');
  const detached = page.waitForEvent('framedetached');
  await page.evaluate(() => {
    window.worker.terminate();
    document.querySelector('iframe').remove();
  });
  await Promise.all([closed, detached]);
  const retired = await readBrowserCalls(page);
  assert.deepEqual(retired.frames, ['unknown']);
  assert.deepEqual(retired.workers, ['unknown']);

  const transient = page.waitForEvent('framedetached');
  await page.evaluate(() => {
    const child = document.createElement('iframe');
    document.body.append(child);
    child.contentWindow.JSON.stringify('unobserved');
    child.remove();
  });
  await transient;
  const next = await readBrowserCalls(page);
  assert.deepEqual(next.frames, ['unknown']);
  assert.deepEqual(next.workers, []);
  assert.deepEqual((await readBrowserCalls(page)).frames, []);
});

test('a dedicated HTTP worker is counted from startup and resolves script-relative imports', async t => {
  const server = createServer((request,response) => {
    if (request.url === '/') {
      response.writeHead(200, {'Content-Type':'text/html', 'Content-Security-Policy':"worker-src 'self'"});
      response.end('<title>worker</title>');
    } else {
      response.writeHead(200, {'Content-Type':'text/javascript'});
      if (request.url === '/document/layout.js') {
        response.end('"use strict"; JSON.parse("0"); importScripts("./table.js"); self.postMessage(location.pathname);');
      } else if (request.url === '/document/table.js') {
        response.end('new TextEncoder().encode("A");');
      } else response.end();
    }
  }).listen(0,'127.0.0.1');
  t.after(()=>server.close());
  await once(server,'listening');
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(()=>browser.close());
  const page = await browser.newPage();
  await observeBrowserOperations(page, undefined, '**/document/layout.js');
  await page.goto('http://127.0.0.1:' + server.address().port);
  const location = await page.evaluate(()=>new Promise((resolve,reject)=>{
    window.worker = new Worker('/document/layout.js');
    worker.onmessage = event => resolve(event.data);
    worker.onerror = event => reject(new Error(event.message));
  }));
  assert.equal(location,'/document/layout.js');
  const [worker] = (await readBrowserCalls(page)).workers;
  assert.equal(worker['JSON.parse'],1);
  assert.equal(worker['TextEncoder.encode'],1);
  assert.equal((await readBrowserCalls(page)).workers[0]['JSON.parse'],0);
});

test('browser frame admission includes rejects and counts only executed stream credit and event checks', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const mux = `
    function text(e){let t=e.indexOf(\`\n\`);if(t<4||e[2]!==":")return}
    function chunk(e){let t=new DataView(e);if(t.byteLength<5||t.getUint8(0)!==ri.BinaryChunk)return}
    function credit(t){if(!t.closed&&(t.deliveredSinceReplenish+=1,t.deliveredSinceReplenish>=2))t.deliveredSinceReplenish=0}
  `;
  const gateway = `
    function receive(active,data){if(!active)return;if(typeof data!==\`string\`)throw new Error(\`api gateway: Remote stream WebSocket requires text messages\`)}
    function ready(value){if(!isRemoteEventRecord(value)||!hasExactRemoteEventKeys(value,[\`type\`,\`clientId\`,\`host\`]))invalidRemoteEventFrame()}
    function event(value){if(!isRemoteEventRecord(value))invalidRemoteEventFrame()}
    function isRemoteEventRecord(){return false}
    function invalidRemoteEventFrame(){}
  `;
  async function open(product, source) {
    const page = await browser.newPage();
    await observeBrowserOperations(page, product);
    const script = product === 'native' ? '/document/assets/workbench.js'
      : `/plugins/??a/client.js,${referenceGateway}/client.js,b/client.js&rev=0`;
    await page.route('**/*', route => route.request().resourceType() === 'document'
      ? route.fulfill({contentType:'text/html', body:'<script src="' + script + '"></script>'})
      : route.fulfill({contentType:'text/javascript',body:source}));
    await page.goto('https://fixture.invalid/');
    return page;
  }
  async function counts(page) {
    const {document} = await readBrowserCalls(page);
    return [document['Application.verify'], document['Application.budget']];
  }
  const native = await open('native', mux);
  assert.deepEqual(await counts(native), [0,0]);
  await native.evaluate(() => {
    text('');
    text('00:1\n');
    chunk(new ArrayBuffer(0));
    credit({closed:true});
    const stream = {deliveredSinceReplenish:0};
    credit(stream);
    credit(stream);
  });
  assert.deepEqual(await counts(native), [3,2]);
  assert.deepEqual(await counts(native), [0,0]);
  await native.close();

  const reference = await open('reference', gateway);
  await reference.evaluate(() => {
    receive(false, null);
    receive(true, 'message');
    try { receive(true, null); } catch {}
    ready(null);
    event(null);
  });
  assert.deepEqual(await counts(reference), [4,0]);
  assert.deepEqual(await counts(reference), [0,0]);
  await reference.close();

  const changed = await open('native', mux.replace('new DataView(e)', 'new DataView(e,0)'));
  const cells = totals([{browser:[await readBrowserCalls(changed)],hosts:{}}]);
  assert.deepEqual(cells.verification.coverage.missing_realms, ['document:0']);
  assert.deepEqual(cells.budgets.coverage.observed_realms, ['document:0']);
  assert.deepEqual(await counts(changed), [NaN,0]);
  await changed.close();
  const duplicate = await open('native', mux + 'function other(t){t.deliveredSinceReplenish+=1,t.deliveredSinceReplenish>=2}');
  assert.deepEqual(await counts(duplicate), [0,NaN]);
});

test('fixture requests preserve exact wire bytes without charging the document for driver JSON', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  await observeBrowserOperations(page);
  const requests = [];
  const payload = {text:'line\n界🦀"\\', empty:null, items:[1,false]};
  const responses = [' { "result": "界🦀" }\n', 'not JSON', ''];
  await page.route('https://fixture.invalid/**', async route => {
    const request = route.request();
    if (request.resourceType() === 'document') return route.fulfill({contentType:'text/html', body:'<title>Fixture</title>'});
    requests.push(request.postDataBuffer());
    await route.fulfill({contentType:'application/json', body:responses[requests.length - 1]});
  });
  await page.goto('https://fixture.invalid/');
  const expected = [{result:'界🦀'}, 'not JSON', null];
  for (const [index, rawText] of responses.entries()) {
    const result = await rsiApi(page, protocols.api, 'connection', 'describe', 1, 'read', payload);
    assert.deepEqual(result, {status:200, rawText, body:expected[index]});
  }
  assert.deepEqual(requests, responses.map(() => Buffer.from(JSON.stringify(payload))));
  const {document} = await readBrowserCalls(page);
  assert.equal(document.fetch, responses.length);
  assert.equal(document['JSON.stringify'], 0);
  assert.equal(document['JSON.parse'], 0);
});
