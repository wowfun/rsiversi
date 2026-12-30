import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { fixtureReply } from '../web-product/service.mjs';
import { protocols, rsiApi } from '../web-product/workbench-browser.mjs';

export async function nativeHistory(page, target, before) {
  const response = await rsiApi(page, protocols.session, 'session', 'conversation-history', 16, 'read',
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

export async function verifyStreamWarmup(prompt, readPage) {
  await verifyEntries(2, readPage, (index, { role, text }) => {
    if (index === 0) assert(role === 'user' && text === prompt, 'wrong streaming warmup');
    else assert(role === 'assistant' && text.trimEnd() === 'Ack:', 'wrong warmup acknowledgement');
  });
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
  const boundary = '[data-chat-flow] [data-chat-anchor-key]';
  const attribute = 'data-chat-anchor-key';
  const button = page.locator(more);
  while (await button.count()) {
    if (native) {
      // The outline already includes every earlier Turn on the first page.
      await button.click();
      await page.waitForFunction(selector => document.querySelector(selector)?.ariaDisabled !== 'true', more);
      continue;
    }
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
  const pane = page.locator('[data-conversation-scroll]');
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

async function pairedClicks(page, product, baseline) {
  const blank = await page.context().newPage();
  const samples = [];
  const floor_samples_ms = [];
  try {
    for (let i = 0; i < 7; i++) {
      await page.bringToFront();
      samples.push(await product());
      await blank.bringToFront();
      floor_samples_ms.push(await baseline(blank));
    }
  } finally {
    await blank.close();
    await page.bringToFront();
  }
  return {samples, floor_samples_ms};
}

async function openAnswer(row, answer) {
  await row.click({trial:true});
  await row.evaluate(watchAnswer, answer);
  await row.click();
  return row.page().evaluate(() => window.conversationOpenSample);
}

export async function measureConversationOpen(page, row, answer, ready) {
  const lastAnswer = page.getByText(answer, {exact:true}).last();
  const server = createServer((request, response) => {
    response.setHeader('cache-control', 'no-store');
    if (request.url === '/answer') response.end(answer);
    else if (request.url === '/') response.end('<!doctype html><button data-row-key="blank">Saved</button><p></p>');
    else response.writeHead(404).end();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  try {
    const {samples, floor_samples_ms} = await pairedClicks(page, async () => {
      await page.getByRole('button', {name:/^new session$/i}).filter({hasText:/new session/i}).click();
      await lastAnswer.waitFor({state:'hidden'});
      await page.reload({waitUntil:'domcontentloaded'});
      await ready();
      await row.waitFor();
      assert.equal(await row.evaluate(element => element.matches('[aria-current="page"],[aria-selected="true"]')),
        false, 'the saved conversation must be unselected after reload');
      assert.equal(await lastAnswer.count(), 0, 'the corpus must be closed before timing');
      const elapsed = await openAnswer(row, answer);
      await lastAnswer.waitFor();
      await assertSelected(row);
      return elapsed;
    }, async blank => {
      await blank.goto('http://127.0.0.1:' + server.address().port + '/');
      const button = blank.locator('button');
      await button.evaluate(button => {
        button.onclick = async () => {
          const response = await fetch('/answer');
          document.querySelector('p').textContent = await response.text();
        };
      });
      return openAnswer(button, answer);
    });
    return {open_ms:samples, floor_samples_ms};
  } finally {
    server.close();
  }
}

async function switchTab(trajectory, selectors) {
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
  return trajectory.page().evaluate(() => window.trajectorySwitchSample);
}

export async function measureTrajectorySwitch(page, prompt, product, row) {
  const chat = page.getByRole('tab', {name:'Chat', exact:true});
  const trajectory = page.getByRole('tab', {name:'Trajectory', exact:true});
  const answer = page.getByText('Reviewed: ' + prompt, {exact:true}).last();
  const selectors = product === 'native'
    ? { viewport: '[data-conversation-scroll]:has(.rsi-transcript[aria-labelledby="rsi-tab-trajectory"])', row: 'article[data-entry-id]' }
    : { viewport: '[data-trajectory-scroll]', row: 'tr[data-trajectory-row-key]' };
  const {samples, floor_samples_ms} = await pairedClicks(page, async () => {
    await chat.click();
    await answer.scrollIntoViewIfNeeded();
    assert.equal(await chat.getAttribute('aria-selected'), 'true');
    assert.equal(await page.locator(selectors.viewport).count(), 0);
    const elapsed = await switchTab(trajectory, selectors);
    await assertSelected(row);
    return elapsed;
  }, async blank => {
    await blank.setContent('<!doctype html><button role="tab">Trajectory</button><main hidden><article></article></main>');
    const button = blank.locator('button');
    await button.evaluate((button, text) => {
      document.querySelector('article').textContent = text;
      button.onclick = () => {
        button.ariaSelected = 'true';
        document.querySelector('main').hidden = false;
      };
    }, prompt);
    return switchTab(button, {viewport:'main', row:'article'});
  });
  return {switch_ms:samples, floor_samples_ms};
}
