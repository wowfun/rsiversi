import assert from 'node:assert/strict';
import {createRequire} from 'node:module';
import test from 'node:test';
import {launchBrowserOptions} from '../web-product/workbench-browser.mjs';
import {hydrateNativeDirectory, openNewestSession, verifyFlatListOrder} from './flat-list-order.mjs';

const {chromium} = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');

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
  await page.setContent('<button data-action="toggle-session-grouping" data-group-mode="workspace"></button><div class="rsi-session-scroll"></div>');
  await page.evaluate(() => {
    const root = document.querySelector('.rsi-session-scroll');
    const toggle = document.querySelector('[data-action="toggle-session-grouping"]');
    toggle.onclick = () => toggle.dataset.groupMode = 'flat';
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
