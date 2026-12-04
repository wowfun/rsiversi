import assert from 'node:assert/strict';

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
  }
  return result;
}
