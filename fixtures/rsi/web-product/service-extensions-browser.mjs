import assert from 'node:assert/strict';
import {join} from 'node:path';
import {chooseConversationAction} from './workbench-browser.mjs';

export async function checkServiceExtensions(page, locale) {
  await page.evaluate(() => {
    const {controller} = window.__E2E__;
    const {mux} = controller;
    const {call, subscribe} = mux;
    const state = window.__E2E__.extension = {calls: [], stopped: 0, restore() {
      Object.assign(mux, {call, subscribe});
    }};
    mux.call = async function (path, req, signal) {
      if (path.endsWith('/ui/catalog/1/read')) {
        if (req.scope.key !== controller.store.getSnapshot().activeSessionId) throw Error('wrong target');
        const cursor = {bundle:'tools', surface:'query'};
        return req.after ? {entries:[{...cursor, title:'Search'}], next:null} :
          {entries:[{bundle:'tools', surface:'help', title:'Help'}], next:cursor};
      }
      if (path.endsWith('/ui/invoke/1/mutation')) {
        state.calls.push(req);
        if (state.hold) return new Promise((resolve, reject) => { state.fail = () => reject(Error('lost')); });
        return true;
      }
      return call.call(this, path, req, signal);
    };
    mux.subscribe = function (path, req, handlers) {
      if (!path.endsWith('/ui/observe/1/stream')) return subscribe.call(this, path, req, handlers);
      const selection = req.selections[0];
      if (selection.bundle !== 'tools' || selection.surface !== 'query' ||
          selection.scope.key !== controller.store.getSnapshot().activeSessionId) throw Error('wrong selection');
      const presentation = {epoch:'one', reference:{application:'registry', target:'draft', contribution:'tools', name:'query'}};
      const model = {
        actions:[{name:'read'}],
        standard_view:{title:'Search', elements:[
          {kind:'input', label:'Symbol', name:'symbol', value:'', multiline:false},
          {kind:'button', label:'Definition', action:'read', value:'definition'},
          {kind:'button', label:'References', action:'read', value:'references'},
        ]},
      };
      state.emit = (revision, ticket) => handlers.onItem({selection:0, snapshot:{presentation, revision, model}, ticket});
      queueMicrotask(() => state.emit(1, 'first'));
      return () => state.stopped++;
    };
  });
  await chooseConversationAction(page, '[data-action="service-extensions"]');
  const dialog = page.locator('dialog.rsi-service-extensions[open]');
  const button = name => dialog.getByRole('button', {name, exact:true});
  await button(locale === 'en' ? 'Show more extensions' : '显示更多扩展').click();
  await button('Search').click();
  const field = dialog.getByLabel('Symbol');
  await field.fill('Bird');
  if (process.env.RSI_WEB_REPORT) {
    await page.screenshot({path:join(process.env.RSI_WEB_REPORT, 'service-' + locale + '.png')});
  }
  await button('References').evaluate(el => {
    el.click();
    el.click();
  });
  assert(await field.isDisabled());
  const requests = () => page.evaluate(() => window.__E2E__.extension.calls.map(({ticket, action, input}) =>
    [ticket, action.revision, action.action, input.value, input.fields.symbol]));
  assert.deepEqual(await requests(), [['first', 1, 'read', 'references', 'Bird']]);
  await page.evaluate(() => {
    const state = window.__E2E__.extension;
    state.emit(1, null);
    state.emit(1, 'second');
  });
  assert.equal(await field.inputValue(), 'Bird');
  await page.evaluate(() => { window.__E2E__.extension.hold = true; });
  await button('Definition').click();
  assert.deepEqual((await requests())[1], ['second', 1, 'read', 'definition', 'Bird']);
  const notice = dialog.getByRole('status');
  const uncertain = locale === 'en' ?
    'The action may have completed. Check the result before trying again.' : '操作可能已完成，请先检查结果再重试。';
  await page.evaluate(() => window.__E2E__.extension.emit(2, 'third'));
  assert(await field.isDisabled(), 'a new ticket cannot settle an earlier request');
  await page.evaluate(() => window.__E2E__.extension.fail());
  assert.equal(await notice.textContent(), uncertain);
  assert(await field.isEnabled());
  assert.equal((await requests()).length, 2);
  await button('Definition').click();
  await page.evaluate(() => window.__E2E__.extension.fail());
  assert(await field.isDisabled());
  await page.evaluate(() => window.__E2E__.extension.emit(3, 'fourth'));
  assert.equal(await notice.textContent(), uncertain);
  assert(await field.isEnabled());
  assert.equal((await requests()).length, 3);
  await page.evaluate(() => window.__E2E__.extension.emit(1, 'stale'));
  assert.equal(await field.count(), 0);
  assert.equal(await page.evaluate(() => window.__E2E__.extension.stopped), 1);
  await button(locale === 'en' ? 'Back' : '返回').click();
  await button('Search').click();
  await button('References').click();
  await button(locale === 'en' ? 'Back' : '返回').click();
  await button('Search').click();
  await page.evaluate(() => window.__E2E__.extension.fail());
  assert.equal(await notice.count(), 0);
  assert(await field.isEnabled());
  await page.keyboard.press('Escape');
  await page.locator('dialog.rsi-service-extensions').waitFor({state:'detached'});
  await page.locator('[data-action="conversation-actions"]:focus').waitFor();
  assert.equal(await page.evaluate(() => {
    const state = window.__E2E__.extension;
    state.restore();
    return state.stopped;
  }), 3);
}

export async function inspectWorkflowExtension(page, firstSummary, options = {}) {
  await chooseConversationAction(page, '[data-action="service-extensions"]');
  const dialog = page.locator('dialog.rsi-service-extensions[open]');
  const open = name => dialog.getByRole('button', {name, exact:true}).click();
  const fieldLocator = label => dialog.locator('.rsi-surface-field-row')
    .filter({has:page.getByText(label, {exact:true})}).locator('.rsi-surface-field-value');
  const field = label => fieldLocator(label).textContent();
  await open('Workflows');
  await dialog.getByRole('button', {name:'Open workflow 1', exact:true}).waitFor();
  assert.equal(await dialog.getByText('Readiness', {exact:true}).count(), 0);
  assert.equal(await dialog.getByRole('button', {name:'Latest workflows'}).count(), 0);
  assert.equal(await field('Workflow 1'), firstSummary);
  await open('Workflow setup');
  assert.match(await field('Readiness'), /Runtime: Available/);
  await open('Latest workflows');
  await open('Open workflow 1');
  const state = await field('State');
  assert.equal(state, 'Completed');
  const phase = await field('Phase');
  const id = await field('Run');
  if (options.expectChildren) {
    for (let ordinal = 1; ordinal <= options.expectChildren; ordinal++) {
      await fieldLocator(`Child ${ordinal}`).waitFor();
      await dialog.getByRole('button', {name:`Inspect child ${ordinal}`, exact:true}).waitFor();
    }
  }
  const verifyFit = async locator => {
    assert(await locator.evaluate(el => {
      el.scrollIntoView({block:'center'});
      return [el, document.documentElement].every(node => node.scrollWidth <= node.clientWidth + 1);
    }));
  };
  let result;
  if (options.readResult) {
    await open('Read result');
    const resultNode = fieldLocator('Result');
    await resultNode.waitFor();
    result = await resultNode.textContent();
    if (options.checkFit) await verifyFit(resultNode);
    if (options.resultScreenshot) await page.screenshot({path:options.resultScreenshot});
  }
  await open('Read frozen script');
  const scriptNode = fieldLocator('Frozen script');
  await scriptNode.waitFor();
  const script = await scriptNode.textContent();
  if (options.checkFit) await verifyFit(scriptNode);
  if (options.scriptScreenshot) await page.screenshot({path:options.scriptScreenshot});
  await page.keyboard.press('Escape');
  await page.locator('dialog.rsi-service-extensions').waitFor({state:'detached'});
  return {id, state, phase, script, result};
}
