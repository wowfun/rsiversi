import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import test from 'node:test';
import {launchBrowserOptions} from '../web-product/workbench-browser.mjs';
import {referenceSelection} from './shell-process.mjs';
import {searchSavedTitle} from './cold-turn.mjs';
import {seedNativeSessions, hydrateNativeDirectory, measureSearch, openNewestSession, openSearchMatch, resetHistoryIndex, verifyFlatListOrder} from './session-scale-browser.mjs';

const {chromium} = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

test('reference selection retains only the origin and selected session', () => {
  const state = referenceSelection('https://example.test:1234/start?redirect=other#private', 'newest');
  assert.deepEqual(state.cookies, []);
  assert.equal(state.origins.length, 1);
  const [entry] = state.origins;
  assert.equal(entry.origin, 'https://example.test:1234');
  assert.equal(entry.localStorage.length, 1);
  assert.deepEqual(JSON.parse(entry.localStorage[0].value), { sessionId: 'newest' });
});

test('both grouped directories require the selected transcript and the same five rows', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  const sessions = Array.from({length:6}, (_, id) => ({id}));
  await page.setContent(sessions.slice(1).reverse().map(({id}) =>
    `<button data-row-key="session:${id}">${id}</button>`).join('') + '<p>Welcome</p>');
  await page.evaluate(() => {
    document.querySelector('button').onclick = event => {
      event.currentTarget.setAttribute('aria-current', 'page');
      document.querySelector('p').textContent = 'Complete reply';
    };
  });
  assert.equal(await openNewestSession(page, 'native', sessions, 'Complete  reply '), 'session:5');
  await page.locator('button').first().evaluate(row => row.setAttribute('aria-selected', 'true'));
  assert.equal(await openNewestSession(page, 'reference', sessions, 'Complete reply'), 'session:5');
  await page.locator('button').last().evaluate(row => row.remove());
  await assert.rejects(openNewestSession(page, 'native', sessions, 'Complete reply'), /newest corpus rows/);
  page.setDefaultTimeout(300);
  await assert.rejects(openNewestSession(page, 'reference', sessions, 'Complete'), /Timeout/);
});

test('directory preparation waits for public pages in grouped mode and rejects a failed read', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setContent('<button data-action="session-view-options"></button><div class="rsi-session-scroll" data-group-mode="workspace"></div>');
  await page.evaluate(() => {
    const root = document.querySelector('.rsi-session-scroll');
    const toggle = document.querySelector('[data-action="session-view-options"]');
    toggle.onclick = () => root.dataset.groupMode = 'flat';
    window.requests = [];
    const appendPage = page => {
      const more = document.createElement('button');
      more.dataset.action = 'page-sessions';
      more.onclick = () => {
        window.requests.push([page, document.activeElement === toggle]);
        more.setAttribute('aria-busy','true');
        requestAnimationFrame(() => requestAnimationFrame(() => {
          more.remove();
          if (page < 3) appendPage(page + 1);
        }));
      };
      root.append(more);
    };
    appendPage(1);
  });
  await hydrateNativeDirectory(page);
  assert.deepEqual(await page.evaluate(() => window.requests), [[1,true],[2,true],[3,true]]);
  await page.evaluate(() => document.querySelector('.rsi-session-scroll').innerHTML =
    '<p role="status">Unavailable</p><button data-action="page-sessions">Retry</button>');
  await assert.rejects(hydrateNativeDirectory(page), /page read failed/);
  await page.locator('[data-action="session-view-options"]').click();
  await assert.rejects(hydrateNativeDirectory(page), /must stay grouped/);
});

test('flat-list order covers every identity and title across overlapping viewports', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  for (const mode of ['native', 'reference']) {
    const count = 64;
    await page.setContent('<section class="rsi-session-scroll" data-sidebar-list-area style="height:100px;overflow:auto"><div style="position:relative"></div></section>');
    await page.evaluate(({mode, count}) => {
      const port = document.querySelector('section');
      const list = port.firstElementChild;
      list.style.height = count * 20 + 'px';
      const ids = Array.from({length: count}, (_, i) => count - i);
      let badTitle = false;
      const render = () => {
        const start = mode === 'native' ? Math.floor(port.scrollTop / 20) : 0;
        const end = mode === 'native' ? start + 6 : count;
        list.replaceChildren(...ids.slice(start, end).map((id, offset) => {
          const suffix = String(id).padStart(5, '0');
          const row = document.createElement('button');
          row.dataset.rowKey = 'session:conv-' + suffix;
          const title = document.createElement('span');
          title.className = 'rsi-session-title';
          title.textContent = 'Session Corpus ' + suffix + (id === 42 && badTitle ? '0' : '');
          row.append(document.createElement('span'), title);
          row.style.cssText = 'position:absolute;height:20px;top:' + ((start + offset) * 20) + 'px';
          return row;
        }));
      };
      port.onscroll = render;
      window.swapInterior = () => { [ids[30], ids[31]] = [ids[31], ids[30]]; render(); };
      window.toggleBadTitle = () => { badTitle = !badTitle; render(); };
      render();
    }, {mode, count});
    assert.equal(await verifyFlatListOrder(page, mode, count), true, mode);
    await page.evaluate(() => window.toggleBadTitle());
    assert.equal(await verifyFlatListOrder(page, mode, count), false, mode);
    await page.evaluate(() => window.toggleBadTitle());
    if (mode === 'reference') {
      await page.evaluate(() => {
        const blank = document.createElement('button');
        blank.dataset.rowKey = 'session:temporary-blank';
        document.querySelector('section').prepend(blank);
      });
      assert.equal(await verifyFlatListOrder(page, mode, count), false, 'an automatic blank changes the workload');
      await page.locator('[data-row-key="session:temporary-blank"]').evaluate(el => el.remove());
    }
    await page.evaluate(() => window.swapInterior());
    assert.equal(await verifyFlatListOrder(page, mode, count), false, mode);
  }
});

test('cold search resets every seeded workspace source once before timing', async () => {
  const sessions = [{id:'one'}, {id:'two'}];
  const source = id => ({
    scope:{workspace:'example', conversation:{kind:'native', id}}, coverage:{indexed_through:'0'},
  });
  const reset = (first, second = []) => resetHistoryIndex('example', sessions, async after => ({
    status:200,
    body: {kind:'progress', sources:after ? second : first, next:after || !second.length ? null : 'next'},
  }));
  assert.deepEqual(await reset([source('two')], [source('one')]), {pages:2, sessions:2});
  await assert.rejects(reset([source('one')]), /incomplete history reset/);
  await assert.rejects(reset([source('one')], [source('one')]), /unexpected or repeated/);
  await assert.rejects(reset([source('one'), source('other')]), /unexpected or repeated/);
  const stale = source('one');
  stale.coverage.indexed_through = '1';
  await assert.rejects(reset([source('two'), stale]), /still indexed/);
  await assert.rejects(reset([]), /empty reset/);
});

test('a single native match still fails work equivalence when indexing is incomplete', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setContent('<input><search class="rsi-history-search"><div data-history="messages"></div><button data-action="index-history">Continue</button></search>');
  await page.evaluate(() => {
    const field = document.querySelector('input');
    field.onkeydown = event => {
      if (event.key === 'Enter') document.querySelector('[data-history]').innerHTML =
        '<div><button data-session-id="one">First</button><p>needle</p></div>';
    };
  });
  const {complete} = await measureSearch(page, page.locator('input'), 'native', {id:'one',title:'First'}, 'needle');
  assert.equal(complete, false);
});

test('cold title searches select the highlighted result over the current row or recent', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  for (const native of [true, false]) {
    const result = native ? '<button data-session-id="one"><mark>Saved</mark> title</button>'
      : '<div role="tree" aria-label="搜索结果"><div role="treeitem"><mark>Saved</mark> title</div></div>';
    await page.setContent(`
      <button data-action="search-history">搜索会话</button>
      <div role="treeitem" data-row-key="session:one" aria-selected="true"
        class="rsi-session-item" data-session-id="one" aria-current="page">Saved title</div>
      <search class="rsi-history-search"><input type="search" placeholder="搜索会话">
        <button data-session-id="one">Saved title</button>
        ${result}
      </search>`);
    await page.locator('mark').evaluate(el => {
      el.parentElement.onclick = () => document.body.dataset.opened = document.querySelector('input').value;
    });
    await searchSavedTitle(page, native, native ? 'one' : 'session:one', 'Saved title');
    assert.equal(await page.locator('body').getAttribute('data-opened'), 'Saved title');
  }
});

test('search timing requires the right identity, a body match and an actionable row on both clients', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  const item = {id:'one', title:'First', reply:'Full match in body'};
  for (const mode of ['native', 'reference']) {
    await page.setContent('<input><search class="rsi-history-search"><div data-history="messages"></div></search><div data-sidebar-list-area><div role="tree" aria-label="Search results"></div></div>');
    await page.evaluate(mode => {
      const input = document.querySelector('input');
      const native = mode === 'native';
      const list = document.querySelector(native ? '[data-history="messages"]' : '[role="tree"]');
      function show() {
        list.innerHTML = native ? '<div><button disabled data-session-id="other">First</button><p>match</p></div>'
          : '<div role="treeitem" aria-disabled="true">First</div>';
        const target = list.querySelector(native ? 'button' : '[role="treeitem"]');
        target.onclick = () => {
          document.body.innerHTML = '<button data-row-key="session:one" aria-current="page" aria-selected="true">First</button><p>Full match in body</p>';
        };
        requestAnimationFrame(() => {
          target.dataset.sessionId = 'one';
          target.textContent = 'Internal ID match';
          requestAnimationFrame(() => {
            target.removeAttribute('disabled');
            target.removeAttribute('aria-disabled');
            requestAnimationFrame(() => {
              target.textContent = 'First match';
              list.append(document.createElement(native ? 'div' : 'p'));
            });
          });
        });
      }
      if (native) input.onkeydown = event => { if (event.key === 'Enter') show(); };
      else input.oninput = show;
    }, mode);
    const result = await measureSearch(page, page.locator('input'), mode, item, 'match');
    assert.equal(result.complete, mode === 'reference', 'duplicate native rows must fail equivalence');
    await page.locator('[data-history="messages"] > div:empty').evaluateAll(rows => rows.forEach(row => row.remove()));
    await openSearchMatch(page, mode, item);
  }
});

test('native scale setup waits once per seed and verifies its outcome before continuing', async t => {
  const browser = await chromium.launch(launchBrowserOptions());
  t.after(() => browser.close());
  const page = await browser.newPage();
  const calls = [];
  await page.route('https://example.test/**', route => {
    const request = route.request();
    if (request.method() === 'GET') return route.fulfill({contentType:'text/html',body:'<main></main>'});
    const operation = request.url().split('/').at(-3);
    if (operation === 'describe') return route.fulfill({json:{wire_version:2, host_epoch:'a'.repeat(32)}});
    const { target, input, session_id } = request.postDataJSON();
    calls.push([operation, target ?? session_id]);
    if (operation === 'wait-idle') assert.equal(input, null);
    const outcome = target === 'bad'
      ? { status: 'failed', code: 'fixture', message: 'seed rejected' }
      : { status: 'completed' };
    const facts = [{ type:'turn_terminal', turn_id:target, outcome }];
    return route.fulfill({json:{target, body: operation === 'history' ? {facts} : null}});
  });
  await page.goto('https://example.test/');
  const rows = ['first', 'bad', 'later'].map(id => ({id, prompt:'seed ' + id}));
  await assert.rejects(seedNativeSessions(page, rows, 'workspace'), /msg_seed_bad_2 .*failed fixture seed rejected/);
  assert.deepEqual(calls, ['first','bad'].flatMap(id =>
    ['create','submit','wait-idle','history'].map(operation => [operation,id])));
  calls.length = 0;
  await seedNativeSessions(page, rows.slice(0,1));
  assert.deepEqual(calls, ['submit','wait-idle','history'].map(operation => [operation,'first']));
});
