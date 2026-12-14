import assert from 'node:assert/strict';
import { fixtureReply } from '../web-product/service.mjs';

export async function verifyStoredTurns(prompts, readPage) {
  let remaining = prompts.length * 2;
  let before;
  let cursor;
  do {
    const page = await readPage(before, cursor);
    cursor ??= page.cursor;
    assert(Number.isSafeInteger(cursor) && page.cursor === cursor, 'history cursor changed');
    for (let i = page.entries.length - 1; i >= 0; i--) {
      const { role, text } = page.entries[i];
      const index = --remaining;
      const prompt = prompts[Math.floor(index / 2)];
      const reply = index % 2 === 1;
      assert(index >= 0 && role === (reply ? 'assistant' : 'user') && text === (reply ? fixtureReply(prompt) : prompt),
        'unexpected conversation message at position ' + index);
    }
    if (page.next == null) break;
    assert(page.next < (before ?? cursor + 1), 'history cursor did not move backwards');
    before = page.next;
  } while (true);
  assert.equal(remaining, 0, 'incomplete conversation');
  return { verified_turns: prompts.length, durable_seq: cursor };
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
