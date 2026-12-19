import assert from 'node:assert/strict';
import { serveMarket } from '../web-product/market-repositories.mjs';
import { protocols, rsiApi, waitForWorkbench } from '../web-product/workbench-browser.mjs';
import { referenceMarketBundle } from './shell-process.mjs';
import { referenceCall } from './schedule.mjs';

async function nativeSources(page, entries) {
  async function call(action, body = {}) {
    const response = await rsiApi(page, protocols.configuration, 'package-market', action, 2,
      action === 'status' ? 'read' : 'mutation', body);
    assert.equal(response.status, 200, action);
    return response.body;
  }
  let selection = await call('status');
  assert(!selection.sources?.length);
  for (const source of entries) {
    selection = await call('discover', {source, save_version:selection.sources_version});
    assert.deepEqual(selection.listing.source, source);
    assert.equal(selection.listing.packages.length, 3);
  }
  assert.deepEqual(selection.sources, entries);
  await page.reload();
  await waitForWorkbench(page);
  assert.deepEqual((await call('status')).sources, entries);
}

async function referenceSources(page, entries) {
  const call = (name, args = {}) => referenceCall(page, 'pluginMarket/' + name, args);
  await referenceCall(page, 'pluginManager/setBundleEnabled', {
    name:referenceMarketBundle, enabled:true,
  });
  const urls = entries.map(source => source.url + '/index.json');
  const original = (await call('listIndexes')).map(entry => entry.url);
  await call('setIndexes', {urls:[...original, ...urls]});
  for (const url of urls) {
    const result = await call('search', {url, query:{sort:{kind:'index'},offset:0,limit:100}});
    assert.equal(result.url, url);
    assert.equal(result.entries.length, 3);
  }
  await page.reload();
  await page.locator('[data-composer-input]').first().waitFor();
  assert.deepEqual((await call('listIndexes')).map(entry => entry.url), [...original, ...urls]);
}

export async function exerciseMarket(page, product) {
  const {server, repository, requests} = await serveMarket();
  const entries = ['first','second'].map(repository);
  try {
    if (product === 'native') await nativeSources(page, entries);
    else await referenceSources(page, entries);
    assert.equal(requests.length, 2);
    return {sources:2, listings:requests.length, reopened:true, signed:product === 'native'};
  } finally {
    server.close();
  }
}
