import assert from 'node:assert/strict';
import { ensureHostEpoch, protocols } from '../web-product/workbench-browser.mjs';

// One browser call for the batch. Either append to an existing conversation
// or create a fresh session per row in the supplied workspace.
export async function seedNativeSessions(page, specs, workspace, concurrency = 1) {
  const { name, version } = protocols.session;
  const epoch = await ensureHostEpoch(page);
  await page.evaluate(async ({ url, epoch, specs, workspace, concurrency }) => {
    const headers = {
      'content-type': 'application/json', 'x-rsi-wire-version': '2', 'x-rsi-csrf': '1', 'x-rsi-host-epoch': epoch,
    };
    const call = async (route, payload, parseJson = false) => {
      const body = JSON.stringify(payload);
      for (let attempt = 0; ; attempt++) {
        try {
          const response = await fetch(url + route, { method: 'POST', headers, body });
          if (response.status !== 200) {
            await response.arrayBuffer().catch(() => {});
            throw Error(`session/${route} failed (${response.status})`);
          }
          if (parseJson) return await response.json();
          await response.arrayBuffer();
          return null;
        } catch (err) {
          if (!(err instanceof TypeError) || attempt >= 2) throw err;
          await new Promise(resolve => setTimeout(resolve, 20));
        }
      }
    };
    const entries = specs.entries();
    async function seed() {
      for (const [index, { id: target, prompt }] of entries) {
        if (workspace) {
          await call('create/12/mutation', { workspace_id: workspace, session_id: target, agent_preset_id: null });
        }
        const message_id = `msg_seed_${target}_${index + 1}`;
        await call('submit/8/mutation', { target, input: {
          origin: 'user', delivery: workspace ? 'steer' : 'next_turn', message_id,
          content: [{ kind: 'text', text: prompt }], model: null, reasoning_effort: null, sandbox: null,
        } });
        await call('wait-idle/1/read', { target, input: null });
        const history = await call('history/11/read', { target, input: { before: null, limit: 1 } }, true);
        const last = history.body.facts.at(-1);
        if (last?.type !== 'turn_terminal' || last.outcome.status !== 'completed') {
          const reason = last?.type === 'turn_terminal'
            ? [last.outcome.status, last.outcome.code, last.outcome.message].filter(Boolean).join(' ')
            : 'last fact ' + (last?.type ?? 'missing');
          throw Error(`Seed ${message_id} did not complete (${reason})`);
        }
      }
    }
    await Promise.all(Array.from({ length: concurrency }, seed));
  }, { url: `/api/v2/${name}/${version}/session/`, epoch, specs, workspace, concurrency });
}

export async function openNewestSession(page, mode, sessions, reply) {
  const keys = sessions.slice(-5).reverse().map(({id}) => 'session:' + id);
  const row = `[data-row-key="${keys[0]}"]`;
  const native = mode === 'native';
  if (native) await page.locator(row).click();
  await page.locator(row + (native ? '[aria-current="page"]' : '[aria-selected="true"]')).waitFor();
  await page.getByText(reply, {exact:true}).waitFor();
  assert.deepEqual(
    await page.locator('[data-row-key^="session:"]').evaluateAll(rows => rows.map(row => row.dataset.rowKey)),
    keys,
    `The grouped ${mode} directory must contain only the newest corpus rows`,
  );
  return keys[0];
}

// Load summaries without warming the measured flat list or moving focus into new rows.
export async function hydrateNativeDirectory(page) {
  const toggle = page.locator('[data-action="session-view-options"]');
  await toggle.focus();
  await page.locator('.rsi-session-scroll > [data-action="page-sessions"]').waitFor({state:'attached'});
  await page.waitForFunction(() => {
    if (document.querySelector('[data-action="toggle-session-grouping"]')?.dataset.groupMode !== 'workspace') {
      throw new Error('Directory preparation must stay grouped');
    }
    const root = document.querySelector('.rsi-session-scroll');
    if (root.querySelector(':scope > [role="status"]')) throw new Error('Directory page read failed');
    if (root.querySelectorAll('[data-row-key^="session:"]').length > 5) throw new Error('Directory preparation exposed extra rows');
    const more = root.querySelector(':scope > [data-action="page-sessions"]');
    if (!more) return true;
    if (!more.hasAttribute('aria-busy')) more.click();
    return false;
  });
}

// Capture the complete user-visible ordering outside the timing and instrumentation passes.
export async function verifyFlatListOrder(page, mode, count) {
  return page.evaluate(async ({ mode, count }) => {
    const native = mode === 'native';
    const port = document.querySelector(native ? '.rsi-session-scroll' : '[data-sidebar-list-area]');
    if (!port || port.clientHeight <= 0) return false;
    const selector = '[data-row-key^="session:"]';
    let next = count;
    let top = 0;
    for (;;) {
      if (native) {
        port.scrollTop = top;
        port.dispatchEvent(new Event('scroll'));
        await new Promise(requestAnimationFrame);
      }
      const rows = port.querySelectorAll(selector);
      if (rows.length === 0) return false;
      const first = Number(rows[0].dataset.rowKey.slice('session:conv-'.length));
      if (!Number.isInteger(first) || first > count || first < next) return false;
      for (let i = 0; i < rows.length; i++) {
        const number = first - i;
        const suffix = String(number).padStart(5, '0');
        // The reference row places the marquee title between the leading status and trailing actions.
        const title = rows[i].querySelector(native ? '.rsi-session-title' : ':scope > span:nth-of-type(2)');
        if (number <= 0 || rows[i].dataset.rowKey !== 'session:conv-' + suffix ||
            title?.textContent !== 'Session Corpus ' + suffix) return false;
      }
      next = Math.min(next, first - rows.length);
      if (!native || port.scrollTop >= port.scrollHeight - port.clientHeight - 1) return next === 0;
      top = Math.min(port.scrollHeight - port.clientHeight, port.scrollTop + Math.max(1, Math.floor(port.clientHeight / 2)));
    }
  }, { mode, count });
}

const results = {
  native: 'search.rsi-history-search [data-history="messages"] > div',
  reference: '[data-sidebar-list-area] [role="tree"][aria-label="Search results"] [role="treeitem"]',
};

// Start on input in both clients, including any debounce and explicit submission.
export async function resetHistoryIndex(workspace, sessions, resetPage) {
  const remaining = new Set(sessions.map(row => row.id));
  let after = null;
  let pages = 0;
  do {
    const {body, status} = await resetPage(after);
    assert.equal(status, 200, 'history reset failed');
    assert.equal(body.kind, 'progress');
    assert(body.sources.length, 'empty reset page');
    for (const {scope, coverage} of body.sources) {
      assert.equal(scope.workspace, workspace);
      assert.equal(scope.conversation.kind, 'native');
      assert(remaining.delete(scope.conversation.id), 'unexpected or repeated reset source');
      assert.equal(coverage.indexed_through, '0', 'history source still indexed');
    }
    pages++;
    after = body.next;
  } while (after);
  assert.equal(remaining.size, 0, 'incomplete history reset');
  return {pages, sessions: sessions.length};
}

export async function measureSearch(page, input, mode, {id, title}, token) {
  const native = mode === 'native';
  const selector = results[mode];
  await page.evaluate(({native, selector, id, title, token}) => {
    window.__searchReady = new Promise((resolve, reject) => {
      document.addEventListener('input', () => {
        const start = performance.now();
        const pending = native ? '.rsi-history-search form[aria-busy="true"]'
          : '[data-sidebar-list-area] [role="status"][aria-label="Searching session history…"]';
        const ready = () => {
          if (document.querySelector(pending)) return;
          const row = document.querySelector(selector);
          const target = native ? row?.querySelector('button[data-session-id]') : row;
          if (!target || !row.textContent.includes(token)) return;
          if (!target.textContent.includes(title) || (native && target.dataset.sessionId !== id)) return;
          const rect = target.getBoundingClientRect();
          const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
          if (!target.contains(hit) || target.matches(':disabled, [aria-disabled="true"]')) return;
          const ms = performance.now() - start;
          observer.disconnect();
          clearTimeout(deadline);
          resolve(ms);
        };
        const observer = new MutationObserver(ready);
        observer.observe(document.body, {subtree:true, childList:true, characterData:true, attributes:true});
        const deadline = setTimeout(() => {
          observer.disconnect();
          reject(new Error('No actionable message match for ' + id));
        }, 120_000);
      }, {capture:true, once:true});
    });
  }, {native, selector, id, title, token});
  await input.fill(token);
  if (native) await input.press('Enter');
  const ms = await page.evaluate(() => window.__searchReady);
  const rows = page.locator(selector);
  const complete = await rows.count() === 1 && (await rows.first().innerText()).includes(token)
    && (!native || await page.locator('search.rsi-history-search [data-action="index-history"]').count() === 0);
  return {ms, complete};
}

// Selection and transcript loading are checked outside the timed response.
export async function openSearchMatch(page, mode, {id, reply}) {
  const native = mode === 'native';
  const row = page.locator(results[mode]);
  await (native ? row.locator('button[data-session-id]') : row).click();
  await page.locator('[data-row-key="session:' + id + '"]' + (native ? '[aria-current="page"]' : '[aria-selected="true"]')).waitFor();
  await page.getByText(reply, {exact:true}).waitFor();
}
