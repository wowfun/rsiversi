import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';

// Measure from the dispatched click, independently of Playwright's actionability waits.
export async function transition(page, trigger, selector, { text, absent = false } = {}) {
  await page.evaluate(({ selector, text, absent }) => {
    const reached = () => [...document.querySelectorAll(selector)].some(element =>
      (text === undefined || element.textContent.trim() === text) && element.checkVisibility()) !== absent;
    if (reached()) throw Error('Expected a state change on click: ' + selector);
    window.__transition = new Promise((resolve, reject) => {
      window.addEventListener('click', () => {
        const start = performance.now();
        const check = () => {
          if (reached()) resolve(performance.now() - start);
          else if (performance.now() - start > 30_000) reject(Error('Timed out waiting for ' + selector));
          else requestAnimationFrame(check);
        };
        requestAnimationFrame(check);
      }, { capture: true, once: true });
    });
  }, { selector, text, absent });
  await trigger.click();
  return page.evaluate(() => window.__transition);
}

export async function measureTransitions(page, report, product, runRound) {
  const blank = await page.context().newPage();
  await blank.setContent('<button id="first">Open</button><button id="second" hidden>Close</button>');
  await blank.evaluate(() => {
    const first = document.getElementById('first');
    const second = document.getElementById('second');
    first.onclick = second.onclick = () => {
      first.hidden = !first.hidden;
      second.hidden = !second.hidden;
    };
  });
  const samples_ms = [];
  const floor_samples_ms = [];
  const components_ms = [];
  const checks = [];
  for (let round = 0; round <= 5; round++) {
    await page.bringToFront();
    const { components: parts, verified } = await runRound(round);
    await blank.bringToFront();
    const open = await transition(blank, blank.locator('#first'), '#second');
    const close = await transition(blank, blank.locator('#second'), '#first');
    if (round > 0) {
      checks.push(verified);
      components_ms.push(parts);
      samples_ms.push(Object.values(parts).reduce((total, time) => total + time, 0));
      floor_samples_ms.push(open + close);
    }
  }
  await writeFile(join(report, 'result.json'), JSON.stringify({
    product,
    browser: page.context().browser().version(),
    samples_ms,
    components_ms,
    floor_samples_ms,
    checks,
  }, null, 2));
}
