import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import test from 'node:test';
import {launchBrowserOptions} from '../web-product/workbench-browser.mjs';
import {instrumentBrowserOperations} from './browser-operations.mjs';

const {chromium} = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('each browser interval counts only calls since its last read', async () => {
  const browser = await chromium.launch(launchBrowserOptions());
  try {
    const page = await browser.newPage();
    await page.addInitScript(instrumentBrowserOperations, true);
    await page.route('https://benchmark.invalid/', route => route.fulfill({contentType:'text/html',body:'<title>Probe</title>'}));
    await page.goto('https://benchmark.invalid/');
    const probe = await page.context().newCDPSession(page);
    const read = async expression => {
      const {result, exceptionDetails} = await probe.send('Runtime.evaluate', {expression,returnByValue:true});
      assert.equal(exceptionDetails, undefined);
      return result.value;
    };
    await read('window.__rsiBenchmarkReadCalls()');
    assert.equal(await read('JSON.parse(JSON.stringify("界"))'), '界');
    assert.equal(await read('new TextEncoder().encode("界").length'), 3);
    assert.equal(await read('atob(btoa("roundtrip"))'), 'roundtrip');
    const calls = await read('window.__rsiBenchmarkReadCalls()');
    assert.equal(calls.atob, 1);
    assert.equal(calls.btoa, 1);
    assert.equal(calls['JSON.stringify'], 1);
    assert.equal(calls['JSON.parse'], 1);
    assert.equal(calls['TextEncoder.encode'], 1);
    assert.equal(calls['SubtleCrypto.digest'], 0);
    const empty = await read('window.__rsiBenchmarkReadCalls()');
    assert(Object.values(empty).every(value => value === 0 || value === null));
  } finally {
    await browser.close();
  }
});
