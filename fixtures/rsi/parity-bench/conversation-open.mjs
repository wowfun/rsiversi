import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { fixtureReply } from '../web-product/service.mjs';
import { protocols, rsiApi } from '../web-product/workbench-browser.mjs';

export async function nativeHistory(page, target, before) {
  const response = await rsiApi(page, protocols.session, 'session', 'conversation-history', 14, 'read',
    { target, input: { before: before ?? null, limit: 128, include_inherited: false } });
  assert.equal(response.status, 200);
  assert.equal(response.body.target, target);
  const { entries, durable_seq: cursor, next_before_seq: next, unmatched_tool_intents: intents } = response.body.body;
  return { entries, cursor, next, intents };
}

export function referenceHistory(page, sessionId, beforeSeq, throughSeq) {
  return page.evaluate(async request => {
    const method = 'session/events';
    const response = await fetch('api/' + method, {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ type: 'client-request', rpcId: crypto.randomUUID(), method, payload: { args: { request } } }),
    });
    const { result } = await response.json();
    if (!result?.ok) throw Error('Cannot read committed session events');
    const { records, cursor, hasMore } = result.value;
    const entries = [];
    for (const { event: { type, data } } of records) {
      if (type === 'user/message' && data.source.kind === 'user') {
        entries.push({ role: 'user', text: data.content.map(part => part.text).join('') });
      } else if (type === 'assistant/message') {
        const { content } = data.message;
        const text = kind => content.filter(part => part.type === kind).map(part => part.text).join('');
        entries.push({ role: 'assistant', text: text('text'), reasoning: text('reasoning'),
          call: content.find(part => part.type === 'tool-call') });
      } else if (type === 'tool/result') {
        const { toolCallId, isError, content } = data.message;
        entries.push({ role: 'tool', callId: toolCallId, tool_result: { is_error: isError, content } });
      }
    }
    return { entries, cursor, next: hasMore ? records[0].event.seq : undefined };
  }, { address: { kind: 'session', sessionId }, beforeSeq, throughSeq, maxMessages: 128 });
}

async function verifyEntries(remaining, readPage, check) {
  let before;
  let cursor;
  do {
    const page = await readPage(before, cursor);
    cursor ??= page.cursor;
    assert(Number.isSafeInteger(cursor) && page.cursor === cursor, 'history cursor changed');
    for (let i = page.entries.length - 1; i >= 0; i--) {
      const entry = page.entries[i];
      if (
        entry.role === 'system' &&
        (entry.notice?.kind === 'context' ||
          entry.notice?.kind === 'system_prompt' ||
          entry.notice?.kind === 'compaction' ||
          entry.notice?.kind === 'plugin_compaction')
      ) {
        continue;
      }
      assert(remaining > 0, 'unexpected conversation message');
      check(--remaining, entry);
    }
    if (page.next == null) break;
    assert(page.next < (before ?? cursor + 1), 'history cursor did not move backwards');
    before = page.next;
  } while (true);
  assert.equal(remaining, 0, 'incomplete conversation');
  return cursor;
}

export async function verifyStoredTurns(prompts, readPage) {
  const cursor = await verifyEntries(prompts.length * 2, readPage, (index, { role, text }) => {
    const prompt = prompts[Math.floor(index / 2)];
    const reply = index % 2 === 1;
    assert(role === (reply ? 'assistant' : 'user') && text === (reply ? fixtureReply(prompt) : prompt),
      'unexpected conversation message at position ' + index);
  });
  return { verified_turns: prompts.length, durable_seq: cursor };
}

export async function verifyFoldTurns(turns, readPage) {
  // Results precede calls when walking backwards, including across page breaks.
  let callId;
  let unpaired;
  async function read(before, cursor) {
    const page = await readPage(before, cursor);
    if (unpaired && page.intents?.some(intent => intent.turn_id === unpaired.turn_id
      && intent.effect_id === unpaired.effect_id && intent.name === unpaired.name)) unpaired = undefined;
    return page;
  }
  const cursor = await verifyEntries(turns.length * 4, read, (index, entry) => {
    assert(!unpaired, 'missing matching read intent');
    const turn = turns[Math.floor(index / 4)];
    const { role, text, reasoning, call, tool_result: result } = entry;
    switch (index % 4) {
      case 3:
        assert(role === 'assistant' && text === turn.reply && reasoning === turn.reasoning && !call, 'wrong final answer');
        break;
      case 2:
        assert(role === 'tool' && result.is_error === false, 'expected a successful read');
        assert.deepEqual(result.content, [{ type: 'text', text: turn.toolOutput }]);
        callId = entry.callId;
        if (callId == null) {
          if (entry.intent_seq == null) {
            unpaired = { turn_id: entry.turn_id, effect_id: entry.effect_id, name: turn.toolName };
          } else assert.equal(entry.tool_name, turn.toolName);
          assert.equal(result.value.path, JSON.parse(turn.toolArgs).file_path);
        }
        break;
      case 1:
        assert(role === 'assistant' && !text && reasoning === turn.stepReasoning, 'wrong reasoning before read');
        if (callId != null) assert.deepEqual(call, { type: 'tool-call', id: callId, name: turn.toolName, arguments: turn.toolArgs });
        break;
      case 0:
        assert(role === 'user' && text === turn.prompt, 'wrong fold prompt');
    }
  });
  return { verified_turns: turns.length, verified_reads: turns.length, durable_seq: cursor };
}

async function assertSelected(row) {
  assert(await row.evaluate(element => element.matches('[aria-current="page"],[aria-selected="true"]')),
    'saved conversation lost selection');
}

export async function loadEarlierTurns(page, product) {
  const native = product === 'native';
  const more = native ? '[data-action="earlier-history"]:not([hidden])' : '[data-chat-history] > button:enabled';
  const boundary = native ? '.rsi-turn-rail' : '[data-chat-flow] [data-chat-anchor-key]';
  const attribute = native ? 'data-turn-count' : 'data-chat-anchor-key';
  const button = page.locator(more);
  while (await button.count()) {
    const previous = await page.locator(boundary).first().getAttribute(attribute);
    await button.click();
    // The reference temporarily relabels the same button while keeping the
    // old top row anchored. A change of accessible name is not a completed page.
    await page.waitForFunction(({more, boundary, attribute, previous}) => {
      const current = document.querySelector(boundary)?.getAttribute(attribute);
      return !document.querySelector(more) || current != null && current !== previous;
    }, {more, boundary, attribute, previous});
  }
}

export async function verifyChatBoundaries(page, product, prompts) {
  await page.getByRole('tab', { name: 'Chat', exact: true }).click();
  const pane = page.locator(product === 'native' ? '.rsi-transcript' : '[data-conversation-scroll]');
  const first = pane.getByText(prompts[0], { exact: true }).filter({ visible: true }).first();
  const last = pane.getByText('Reviewed: ' + prompts.at(-1), { exact: true }).last();
  await last.waitFor();
  await loadEarlierTurns(page, product);
  await pane.evaluate(element => { element.scrollTop = 0; });
  await first.click({ trial: true });
  await pane.evaluate(element => { element.scrollTop = element.scrollHeight; });
  await last.click({ trial: true });
}

// Limit the observer to newly mounted text. Scanning the whole document on
// every frame would charge each product for the benchmark's traversal.
function watchAnswer(row, text) {
  window.conversationOpenSample = new Promise((resolve, reject) => {
    const click = event => {
      const selected = event.target.closest('[data-session-id],[data-row-key]');
      if (selected?.getAttribute('data-session-id') !== row.getAttribute('data-session-id')
          || selected?.getAttribute('data-row-key') !== row.getAttribute('data-row-key')) {
        reject(Error('The timing click did not select the saved conversation'));
        return;
      }
      const start = performance.now();
      let marker;
      let frame;
      const observer = new MutationObserver(records => {
        for (const record of records) {
          if (record.type === 'characterData') check(record.target);
          for (const added of record.addedNodes) {
            if (added.nodeType === Node.TEXT_NODE) check(added);
            else {
              const walker = document.createTreeWalker(added, NodeFilter.SHOW_TEXT);
              while (walker.nextNode()) check(walker.currentNode);
            }
          }
        }
      });
      function check(node) {
        const offset = node.data.indexOf(text);
        if (offset < 0) return;
        marker = document.createRange();
        marker.setStart(node, offset);
        marker.setEnd(node, offset + text.length);
        if (!frame) frame = requestAnimationFrame(measure);
      }
      function measure() {
        frame = undefined;
        if (!marker?.startContainer.isConnected) return;
        const rect = marker.getBoundingClientRect();
        const left = Math.max(rect.left, 0);
        const right = Math.min(rect.right, innerWidth);
        const top = Math.max(rect.top, 0);
        const bottom = Math.min(rect.bottom, innerHeight);
        const hit = left < right && top < bottom && document.elementFromPoint((left + right) / 2, (top + bottom) / 2);
        if (hit && marker.startContainer.parentElement.contains(hit)) {
          clearTimeout(timer);
          observer.disconnect();
          resolve(performance.now() - start);
        } else frame = requestAnimationFrame(measure);
      }
      const timer = setTimeout(() => {
        observer.disconnect();
        cancelAnimationFrame(frame);
        reject(Error('The last answer did not enter the viewport'));
      }, 30_000);
      observer.observe(document.body, {subtree:true, childList:true, characterData:true});
    };
    window.addEventListener('click', click, {capture:true, once:true});
  });
}

export async function measureConversationOpen(page, row, answer, ready) {
  const result = [];
  const lastAnswer = page.getByText(answer, {exact:true}).last();
  for (let sample = 0; sample < 7; sample++) {
    await page.getByRole('button', {name:/^new session$/i}).filter({hasText:/new session/i}).click();
    await lastAnswer.waitFor({state:'hidden'});
    await page.reload({waitUntil:'domcontentloaded'});
    await ready();
    await row.waitFor();
    assert.equal(await row.evaluate(element => element.matches('[aria-current="page"],[aria-selected="true"]')),
      false, 'the saved conversation must be unselected after reload');
    assert.equal(await lastAnswer.count(), 0, 'the corpus must be closed before timing');
    await row.click({trial:true});
    await row.evaluate(watchAnswer, answer);
    await row.click();
    result.push(await page.evaluate(() => window.conversationOpenSample));
    await lastAnswer.waitFor();
    await assertSelected(row);
  }
  return result;
}

export async function measureTrajectorySwitch(page, prompt, product, row) {
  const chat = page.getByRole('tab', {name:'Chat', exact:true});
  const trajectory = page.getByRole('tab', {name:'Trajectory', exact:true});
  const answer = page.getByText('Reviewed: ' + prompt, {exact:true}).last();
  const selectors = product === 'native'
    ? { viewport: '.rsi-transcript[aria-labelledby="rsi-tab-trajectory"]', row: 'article[data-entry-id]' }
    : { viewport: '[data-trajectory-scroll]', row: 'tr[data-trajectory-row-key]' };
  const samples = [];
  for (let i = 0; i < 7; i++) {
    await chat.click();
    await answer.scrollIntoViewIfNeeded();
    assert.equal(await chat.getAttribute('aria-selected'), 'true');
    assert.equal(await page.locator(selectors.viewport).count(), 0);
    await trajectory.click({trial:true});
    await trajectory.evaluate((tab, {viewport, row}) => {
      window.trajectorySwitchSample = new Promise((resolve, reject) => {
        tab.addEventListener('click', () => {
          const start = performance.now();
          function measure() {
            const pane = document.querySelector(viewport);
            if (pane && document.querySelector('[role="tab"][aria-selected="true"]')?.textContent.trim() === 'Trajectory') {
              const rect = pane.getBoundingClientRect();
              const x = (Math.max(0, rect.left) + Math.min(innerWidth, rect.right)) / 2;
              const top = Math.max(0, rect.top);
              const height = Math.min(innerHeight, rect.bottom) - top;
              for (let i = 1; i < 20; i++) {
                const hit = document.elementFromPoint(x, top + height * i / 20)?.closest(row);
                if (hit && pane.contains(hit) && hit.innerText.includes('Storage corpus turn ')) {
                  resolve(performance.now() - start);
                  return;
                }
              }
            }
            if (performance.now() - start >= 10_000) reject(Error('No seeded message was hit-testable in Trajectory'));
            else requestAnimationFrame(measure);
          }
          requestAnimationFrame(measure);
        }, {capture:true, once:true});
      });
    }, selectors);
    await trajectory.click();
    samples.push(await page.evaluate(() => window.trajectorySwitchSample));
    await assertSelected(row);
  }
  return samples;
}

export async function measureConversationOpenFloor(page, answer, assetsDir) {
  let workbenchCss = null;
  let font300 = null;
  let font400 = null;
  let font500 = null;
  let iconsSvg = '';
  if (assetsDir) {
    try {
      workbenchCss = readFileSync(join(assetsDir, 'assets/workbench.css'));
      font300 = readFileSync(join(assetsDir, 'assets/montserrat-light.woff2'));
      font400 = readFileSync(join(assetsDir, 'assets/montserrat-regular.woff2'));
      font500 = readFileSync(join(assetsDir, 'assets/montserrat-medium.woff2'));
      iconsSvg = readFileSync(join(assetsDir, 'assets/icons.svg'), 'utf8');
    } catch {}
  }
  const dbDir = mkdtempSync(join(tmpdir(), 'rsi-open-floor-'));
  const db = new DatabaseSync(join(dbDir, 'open-floor.sqlite3'));
  db.exec(
    'PRAGMA journal_mode = WAL;' +
    'CREATE TABLE events (seq INTEGER PRIMARY KEY, role TEXT NOT NULL, payload TEXT NOT NULL);' +
    'CREATE TABLE meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);',
  );
  const ins = db.prepare('INSERT INTO events (seq, role, payload) VALUES (?, ?, ?)');
  db.exec('BEGIN');
  for (let i = 0; i < 480; i++) {
    const turn = (i >> 1) + 1;
    const isUser = (i & 1) === 0;
    const text = i === 479
      ? answer
      : isUser
        ? `Storage corpus turn ${String(turn).padStart(2, '0')}`
        : `Reviewed: Storage corpus turn ${String(turn).padStart(2, '0')}`;
    ins.run(i + 1, isUser ? 'user' : 'assistant', JSON.stringify({ seq: i + 1, turn, role: isUser ? 'user' : 'assistant', text }));
  }
  const insMeta = db.prepare('INSERT INTO meta (k, v) VALUES (?, ?)');
  for (const key of ['commands', 'draft', 'jobs', 'metrics', 'attention', 'files', 'review', 'subtree']) {
    insMeta.run(key, JSON.stringify({ key, revision: 480, active: false, items: [1, 2, 3, 4] }));
  }
  db.exec('COMMIT');
  const selectPage = db.prepare('SELECT seq, role, payload FROM events ORDER BY seq DESC LIMIT 20');
  const selectMeta = db.prepare('SELECT v FROM meta WHERE k = ?');

  const fontCss = font400
    ? '@font-face{font-family:"FloorOpenSans";src:url("/f300.woff2") format("woff2");font-weight:300}' +
      '@font-face{font-family:"FloorOpenSans";src:url("/f400.woff2") format("woff2");font-weight:400}' +
      '@font-face{font-family:"FloorOpenSans";src:url("/f500.woff2") format("woff2");font-weight:500}'
    : '';
  const floorHtml =
    '<!doctype html><html lang="en"><head><meta charset="utf-8">' +
    (workbenchCss ? '<link rel="stylesheet" href="/workbench.css">' : '') +
    '<style>' +
    fontCss +
    '*{box-sizing:border-box}body{margin:0;font:14px/1.45 "FloorOpenSans",system-ui,sans-serif;background:#fff;color:#111}' +
    '#rsi-floor-open-host{position:fixed;inset:0;display:grid;grid-template-columns:260px 1fr}' +
    '#rsi-floor-open-side{border-right:1px solid #e2e4e8;padding:8px;overflow-y:auto}' +
    '#rsi-floor-open-main{display:flex;flex-direction:column;min-width:0;min-height:0;position:relative}' +
    '#rsi-floor-open-head{display:flex;gap:8px;padding:10px 16px;border-bottom:1px solid #e2e4e8}' +
    '#rsi-floor-open-pane{flex:1;overflow-y:auto;padding:20px 24px;container-type:inline-size}' +
    '#rsi-floor-open-outline{position:absolute;right:8px;top:52px;display:flex;flex-direction:column;gap:2px;max-height:80%;overflow:hidden}' +
    '</style></head><body></body></html>';

  const floorServer = createServer((req, res) => {
    const url = req.url || '/';
    if (url === '/') {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(floorHtml);
      return;
    }
    if (url === '/workbench.css' && workbenchCss) {
      res.writeHead(200, { 'content-type': 'text/css; charset=utf-8' }).end(workbenchCss);
      return;
    }
    if (url === '/f300.woff2' && font300) { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font300); return; }
    if (url === '/f400.woff2' && font400) { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font400); return; }
    if (url === '/f500.woff2' && font500) { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font500); return; }
    if (url.startsWith('/open')) {
      const rows = selectPage.all();
      const entries = rows.reverse().map(r => JSON.parse(r.payload));
      res.writeHead(200, { 'content-type': 'application/json; charset=utf-8' }).end(JSON.stringify({ durable_seq: 480, entries }));
      return;
    }
    const qIdx = url.indexOf('s=');
    const key = qIdx >= 0 ? url.slice(qIdx + 2) : 'commands';
    const metaRow = selectMeta.get(key);
    res.writeHead(200, { 'content-type': 'application/json; charset=utf-8' }).end(metaRow?.v ?? '{}');
  });
  floorServer.on('connection', sock => sock.setNoDelay(true));
  floorServer.listen(0, '127.0.0.1');
  await once(floorServer, 'listening');
  const floorOrigin = `http://127.0.0.1:${floorServer.address().port}`;
  const samples = [];
  try {
    await page.goto(`${floorOrigin}/`, { waitUntil: 'domcontentloaded' });
    await page.evaluate(async svgMarkup => {
      if (svgMarkup) {
        const sprite = document.createElement('div');
        sprite.hidden = true;
        sprite.innerHTML = svgMarkup;
        document.body.append(sprite);
      }
      const wrap = document.createElement('div');
      wrap.id = 'rsi-floor-open-host';
      wrap.className = 'rsi-shell';
      const side = document.createElement('aside');
      side.id = 'rsi-floor-open-side';
      side.className = 'rsi-sidebar';
      const btn = document.createElement('button');
      btn.id = 'rsi-floor-open-row';
      btn.type = 'button';
      btn.className = 'rsi-session-item';
      btn.setAttribute('data-session-id', 'floor-open-session');
      btn.setAttribute('data-row-key', 'session:floor-open-session');
      btn.textContent = 'Floor Conversation';
      side.append(btn);
      for (let s = 0; s < 32; s++) {
        const item = document.createElement('div');
        item.className = 'rsi-session-item';
        item.textContent = `Workspace row ${s + 1}`;
        side.append(item);
      }
      const main = document.createElement('main');
      main.id = 'rsi-floor-open-main';
      main.className = 'rsi-main';
      const head = document.createElement('header');
      head.id = 'rsi-floor-open-head';
      head.className = 'rsi-topbar';
      head.innerHTML = '<strong>Conversation</strong><button type="button" role="tab" aria-selected="true">Chat</button><button type="button" role="tab" aria-selected="false">Trajectory</button>';
      const pane = document.createElement('div');
      pane.id = 'rsi-floor-open-pane';
      pane.className = 'rsi-transcript';
      const outline = document.createElement('nav');
      outline.id = 'rsi-floor-open-outline';
      main.append(head, pane, outline);
      wrap.append(side, main);
      document.body.append(wrap);
      await document.fonts?.ready;

      btn.addEventListener('click', async () => {
        btn.setAttribute('aria-current', 'page');
        pane.replaceChildren();
        outline.replaceChildren();
        const [data] = await Promise.all([
          fetch('/open').then(r => r.json()),
          fetch('/meta?s=commands').then(r => r.json()),
          fetch('/meta?s=draft').then(r => r.json()),
        ]);
        const outFrag = document.createDocumentFragment();
        for (let o = 0; o < 40; o++) {
          const ob = document.createElement('button');
          ob.type = 'button';
          ob.textContent = String(o + 1);
          outFrag.append(ob);
        }
        outline.append(outFrag);
        const frag = document.createDocumentFragment();
        const spacer = document.createElement('div');
        spacer.style.height = '18000px';
        frag.append(spacer);
        for (const entry of data.entries) {
          const art = document.createElement('article');
          art.className = `rsi-entry rsi-entry-${entry.role}`;
          art.dataset.entryId = String(entry.seq);
          const body = document.createElement('div');
          body.className = 'rsi-entry-body';
          const p = document.createElement('p');
          p.textContent = entry.text;
          body.append(p);
          art.append(body);
          if (entry.role === 'assistant') {
            const act = document.createElement('div');
            act.className = 'rsi-entry-actions';
            for (const label of ['Copy', 'Good', 'Bad', 'Fork']) {
              const ab = document.createElement('button');
              ab.type = 'button';
              ab.className = 'rsi-btn-ghost';
              ab.textContent = label;
              act.append(ab);
            }
            const tm = document.createElement('time');
            tm.textContent = '12:00';
            act.append(tm);
            art.append(act);
          }
          frag.append(art);
        }
        pane.append(frag);
        pane.scrollTop = pane.scrollHeight;
      });
    }, iconsSvg);
    const floorRow = page.locator('#rsi-floor-open-row');
    await floorRow.evaluate(watchAnswer, answer);
    await floorRow.click();
    await page.evaluate(() => window.conversationOpenSample);
    for (let i = 0; i < 7; i++) {
      await page.evaluate(() => {
        document.getElementById('rsi-floor-open-row')?.removeAttribute('aria-current');
        document.getElementById('rsi-floor-open-pane')?.replaceChildren();
        document.getElementById('rsi-floor-open-outline')?.replaceChildren();
      });
      await floorRow.evaluate(watchAnswer, answer);
      await floorRow.click();
      samples.push(await page.evaluate(() => window.conversationOpenSample));
    }
  } finally {
    floorServer.closeAllConnections?.();
    floorServer.close();
    try { db.close(); } catch {}
    rmSync(dbDir, { recursive: true, force: true });
  }
  return samples;
}

export async function measureTrajectorySwitchFloor(page, prompt, assetsDir) {
  let workbenchCss = null;
  let font300 = null;
  let font400 = null;
  let font500 = null;
  let iconsSvg = '';
  if (assetsDir) {
    try {
      workbenchCss = readFileSync(join(assetsDir, 'assets/workbench.css'));
      font300 = readFileSync(join(assetsDir, 'assets/montserrat-light.woff2'));
      font400 = readFileSync(join(assetsDir, 'assets/montserrat-regular.woff2'));
      font500 = readFileSync(join(assetsDir, 'assets/montserrat-medium.woff2'));
      iconsSvg = readFileSync(join(assetsDir, 'assets/icons.svg'), 'utf8');
    } catch {}
  }
  const fontCss = font400
    ? '@font-face{font-family:"FloorSans";src:url("/f300.woff2") format("woff2");font-weight:300}' +
      '@font-face{font-family:"FloorSans";src:url("/f400.woff2") format("woff2");font-weight:400}' +
      '@font-face{font-family:"FloorSans";src:url("/f500.woff2") format("woff2");font-weight:500}'
    : '';
  const floorHtml =
    '<!doctype html><html lang="en"><head><meta charset="utf-8">' +
    (workbenchCss ? '<link rel="stylesheet" href="/workbench.css">' : '') +
    '<style>' +
    fontCss +
    '*{box-sizing:border-box}body{margin:0;font:14px/1.45 "FloorSans",system-ui,sans-serif;background:#fff;color:#111}' +
    '#rsi-floor-shell{position:fixed;inset:0;display:grid;grid-template-columns:260px 1fr}' +
    '#rsi-floor-side{border-right:1px solid #e2e4e8;padding:8px;overflow:hidden}' +
    '.srow{height:30px;padding:4px 8px;border-radius:6px;white-space:nowrap;overflow:hidden}' +
    '#rsi-floor-main{display:flex;flex-direction:column;min-width:0;min-height:0;position:relative}' +
    '#rsi-floor-bar{display:flex;gap:8px;padding:8px 16px;border-bottom:1px solid #e2e4e8}' +
    '#rsi-floor-tools{padding:6px 16px;border-bottom:1px solid #e2e4e8}' +
    '#rsi-floor-traj-pane{flex:1;overflow-y:auto;padding:16px;container-type:inline-size}' +
    '#rsi-floor-traj-pane[data-mode="trajectory"]{padding:0 0 16px}' +
    '#rsi-floor-outline{position:absolute;right:8px;top:52px;display:flex;flex-direction:column;gap:2px;max-height:80%;overflow:hidden}' +
    '.chat-card{padding:10px 16px;margin:6px 0;border-radius:16px;background:#f5f6f8}' +
    '.chat-act{display:flex;gap:8px;margin-top:6px;font-size:12px;color:#666}' +
    '.traj-row{display:grid;grid-template-columns:44px minmax(0,1fr) 74px 30px;align-items:center;height:30px;border-bottom:1px solid #eceef2;padding:0 8px}' +
    '</style></head><body></body></html>';
  const floorServer = createServer((req, res) => {
    if (req.url === '/workbench.css' && workbenchCss) {
      res.writeHead(200, { 'content-type': 'text/css; charset=utf-8' }).end(workbenchCss);
      return;
    }
    if (req.url === '/f300.woff2' && font300) { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font300); return; }
    if (req.url === '/f400.woff2' && font400) { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font400); return; }
    if (req.url === '/f500.woff2' && font500) { res.writeHead(200, { 'content-type': 'font/woff2' }).end(font500); return; }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }).end(floorHtml);
  });
  floorServer.on('connection', sock => sock.setNoDelay(true));
  floorServer.listen(0, '127.0.0.1');
  await once(floorServer, 'listening');
  const floorOrigin = `http://127.0.0.1:${floorServer.address().port}`;
  const samples = [];
  try {
    await page.goto(`${floorOrigin}/`, { waitUntil: 'domcontentloaded' });
    await page.evaluate(async ({ text, iconsSvg }) => {
      if (iconsSvg) {
        const sprite = document.createElement('div');
        sprite.hidden = true;
        sprite.innerHTML = iconsSvg;
        document.body.append(sprite);
      }
      const shell = document.createElement('div');
      shell.id = 'rsi-floor-shell';
      shell.className = 'rsi-shell';
      const side = document.createElement('aside');
      side.id = 'rsi-floor-side';
      for (let s = 0; s < 28; s++) {
        const d = document.createElement('div');
        d.className = 'srow';
        d.textContent = `Session ${s + 1}`;
        side.append(d);
      }
      const main = document.createElement('main');
      main.id = 'rsi-floor-main';
      const bar = document.createElement('div');
      bar.id = 'rsi-floor-bar';
      bar.setAttribute('role', 'tablist');
      const chatTab = document.createElement('button');
      chatTab.id = 'rsi-floor-tab-chat';
      chatTab.type = 'button';
      chatTab.setAttribute('role', 'tab');
      chatTab.setAttribute('aria-selected', 'true');
      chatTab.textContent = 'Chat';
      const trajTab = document.createElement('button');
      trajTab.id = 'rsi-floor-tab-traj';
      trajTab.type = 'button';
      trajTab.setAttribute('role', 'tab');
      trajTab.setAttribute('aria-selected', 'false');
      trajTab.textContent = 'Trajectory';
      const tools = document.createElement('div');
      tools.id = 'rsi-floor-tools';
      tools.hidden = true;
      for (let t = 0; t < 5; t++) {
        const tb = document.createElement('button');
        tb.type = 'button';
        tb.textContent = `Opt ${t}`;
        tools.append(tb);
      }
      const canvas = document.createElement('canvas');
      canvas.width = 960;
      canvas.height = 44;
      canvas.style.cssText = 'display:block;width:100%;height:44px';
      tools.append(canvas);
      const outline = document.createElement('nav');
      outline.id = 'rsi-floor-outline';
      for (let o = 0; o < 240; o++) {
        const ob = document.createElement('button');
        ob.type = 'button';
        ob.textContent = String(o + 1);
        outline.append(ob);
      }
      const pane = document.createElement('div');
      pane.id = 'rsi-floor-traj-pane';
      pane.className = 'rsi-transcript';
      const renderChat = () => {
        chatTab.setAttribute('aria-selected', 'true');
        trajTab.setAttribute('aria-selected', 'false');
        pane.setAttribute('aria-labelledby', 'rsi-tab-chat');
        tools.hidden = true;
        outline.hidden = false;
        delete pane.dataset.mode;
        const frag = document.createDocumentFragment();
        const top = document.createElement('div');
        top.style.height = '22000px';
        frag.append(top);
        for (let idx = 0; idx < 18; idx++) {
          const art = document.createElement('article');
          art.className = 'chat-card rsi-entry rsi-entry-assistant';
          const p = document.createElement('div');
          p.className = 'rsi-entry-body';
          p.textContent = `Reviewed: ${text} (${idx})`;
          const act = document.createElement('div');
          act.className = 'chat-act rsi-entry-actions';
          act.innerHTML = '<button type="button">Copy</button><button type="button">Up</button><button type="button">Down</button><button type="button">Fork</button><time>12:00</time>';
          art.append(p, act);
          frag.append(art);
        }
        pane.replaceChildren(frag);
        pane.scrollTop = pane.scrollHeight;
      };
      chatTab.addEventListener('click', renderChat);
      const corpus = Array.from({ length: 960 }, (_, idx) => ({
        id: `e-${idx}`,
        turnId: `t-${idx >> 2}`,
        role: idx % 4 === 0 ? 'user' : idx % 4 === 2 ? 'tool' : 'assistant',
        text: `${text} · entry ${idx}`,
        elapsed: 12 + (idx % 7),
      }));
      trajTab.addEventListener('click', () => {
        chatTab.setAttribute('aria-selected', 'false');
        trajTab.setAttribute('aria-selected', 'true');
        pane.setAttribute('aria-labelledby', 'rsi-tab-trajectory');
        pane.setAttribute('role', 'table');
        tools.hidden = false;
        outline.hidden = true;
        const rowsMap = new Map();
        const ordered = corpus.slice();
        const offsets = new Float64Array(ordered.length + 1);
        let turnNum = 0;
        let lastTurn = '';
        let totalElapsed = 0;
        for (let c = 0; c < ordered.length; c++) {
          const item = ordered[c];
          if (item.turnId !== lastTurn) {
            lastTurn = item.turnId;
            turnNum++;
          }
          totalElapsed += Math.max(1, item.elapsed);
          offsets[c + 1] = totalElapsed;
          rowsMap.set(item, { turn: turnNum, first: c % 4 === 0, elapsed: item.elapsed });
        }
        for (let c = 1; c <= ordered.length; c++) offsets[c] /= totalElapsed;
        const ctx = canvas.getContext('2d');
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        for (let b = 0; b < ordered.length; b++) {
          ctx.fillStyle = b % 2 ? '#977dba' : '#6b93ec';
          ctx.fillRect(Math.floor(offsets[b] * 960), (b % 3) * 14, 3, 10);
        }
        pane.dataset.mode = 'trajectory';
        const frag = document.createDocumentFragment();
        const top = document.createElement('div');
        top.style.height = '13500px';
        frag.append(top);
        for (let idx = 0; idx < 64; idx++) {
          const rec = ordered[ordered.length - 64 + idx];
          const meta = rowsMap.get(rec);
          const art = document.createElement('article');
          art.className = `traj-row rsi-entry rsi-entry-${rec.role}`;
          art.setAttribute('role', 'row');
          art.dataset.recordRole = rec.role;
          art.dataset.floorRow = String(idx);
          const turnEl = document.createElement('div');
          turnEl.className = 'rsi-record-turn';
          turnEl.setAttribute('role', 'cell');
          if (meta.first) turnEl.textContent = `#${meta.turn}`;
          const contentEl = document.createElement('div');
          contentEl.className = 'rsi-record-content';
          contentEl.setAttribute('role', 'cell');
          const toggle = document.createElement('button');
          toggle.type = 'button';
          toggle.className = 'rsi-record-toggle';
          toggle.setAttribute('aria-expanded', 'false');
          const badge = document.createElement('span');
          badge.textContent = rec.role;
          const summary = document.createElement('span');
          summary.textContent = `${text} · row ${idx}`;
          toggle.append(badge, summary);
          const bodyEl = document.createElement('div');
          bodyEl.className = 'rsi-entry-body';
          bodyEl.textContent = rec.text;
          contentEl.append(toggle, bodyEl);
          const dur = document.createElement('div');
          dur.className = 'rsi-record-time';
          dur.setAttribute('role', 'cell');
          dur.textContent = `${meta.elapsed}ms`;
          const more = document.createElement('div');
          more.className = 'rsi-record-more';
          more.setAttribute('role', 'cell');
          const inspWrap = document.createElement('div');
          inspWrap.className = 'rsi-record-inspector';
          const insp = document.createElement('button');
          insp.type = 'button';
          insp.setAttribute('aria-expanded', 'false');
          insp.textContent = '{}';
          inspWrap.append(insp);
          more.append(inspWrap);
          art.append(turnEl, contentEl, dur, more);
          frag.append(art);
        }
        pane.replaceChildren(frag);
        pane.scrollTop = pane.scrollHeight;
      });
      bar.append(chatTab, trajTab);
      main.append(bar, tools, outline, pane);
      shell.append(side, main);
      document.body.append(shell);
      renderChat();
      await document.fonts?.ready;
    }, { text: prompt, iconsSvg });
    const chat = page.locator('#rsi-floor-tab-chat');
    const traj = page.locator('#rsi-floor-tab-traj');
    for (let i = 0; i < 7; i++) {
      await chat.click();
      await traj.click({ trial: true });
      await traj.evaluate(tab => {
        window.__floorTrajSample = new Promise((resolve, reject) => {
          tab.addEventListener('click', () => {
            const start = performance.now();
            function measure() {
              const pane = document.querySelector('#rsi-floor-traj-pane[data-mode="trajectory"]');
              if (pane && document.getElementById('rsi-floor-tab-traj')?.getAttribute('aria-selected') === 'true') {
                const rect = pane.getBoundingClientRect();
                const x = (Math.max(0, rect.left) + Math.min(innerWidth, rect.right)) / 2;
                const top = Math.max(0, rect.top);
                const height = Math.min(innerHeight, rect.bottom) - top;
                for (let k = 1; k < 20; k++) {
                  const hit = document.elementFromPoint(x, top + (height * k) / 20)?.closest('article[data-floor-row]');
                  if (hit && pane.contains(hit) && hit.innerText.includes('Storage corpus turn ')) {
                    resolve(performance.now() - start);
                    return;
                  }
                }
              }
              if (performance.now() - start >= 10_000) reject(Error('Floor trajectory row not hit-testable'));
              else requestAnimationFrame(measure);
            }
            requestAnimationFrame(measure);
          }, { capture: true, once: true });
        });
      });
      await traj.click();
      samples.push(await page.evaluate(() => window.__floorTrajSample));
    }
  } finally {
    floorServer.closeAllConnections?.();
    floorServer.close();
  }
  return samples;
}
