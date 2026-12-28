import assert from 'node:assert/strict';
import {join} from 'node:path';

export async function checkTurnOutline(page, locale) {
  const initial = page.viewportSize();
  const nav = page.locator('.rsi-turn-rail');
  const mark = number => nav.locator('[data-turn-number="' + number + '"]');
  const capture = async name => {
    if (process.env.RSI_WEB_REPORT) await page.screenshot({
      path:join(process.env.RSI_WEB_REPORT, 'outline-' + name + '-' + locale + '.png'),
    });
  };
  try {
    await page.setViewportSize({width:1920, height:670});
    await page.evaluate(() => {
      const {controller} = window.__E2E__;
      const entries = Array.from({length:200}, (_, i) => [
        {id:'question-' + i, factSeq:2*i+1, role:'user', text:i === 1 ? 'Question 2 for the test ghp_' + 'x'.repeat(36) : 'Question ' + (i+1)},
        {id:'reply-' + i, factSeq:2*i+2, role:'assistant', text:('Answer ' + (i+1) + '\n\n').repeat(i < 32 ? 24 : 1)},
      ]).flat();
      controller.store.setState(s => ({...s, entries}));
    });
    await nav.waitFor();
    assert.equal(await nav.getAttribute('data-turn-count'), '200');
    await capture('wide');
    const bounds = await nav.evaluate(el => {
      const box = selector => document.querySelector(selector).getBoundingClientRect();
      const rail = el.getBoundingClientRect();
      return {
        gap:box('.rsi-width-handle[data-side="left"]').left - rail.right,
        bottom:box('.rsi-transcript-area').bottom - rail.bottom,
        top:rail.top - box('.rsi-transcript-area').top,
        marks:el.querySelectorAll('button').length,
      };
    });
    assert(bounds.gap >= 8 && bounds.top >= 0 && bounds.bottom >= 0 && bounds.marks <= 60, JSON.stringify(bounds));
    const strip = page.locator('.rsi-width-handle[data-side="left"]');
    const box = await strip.boundingBox();
    const center = box.x + box.width / 2;
    await page.mouse.move(center, box.y + 40);
    assert.equal(await strip.evaluate(el => el.style.getPropertyValue('--rsi-width-handle-y')), '');
    await page.mouse.down();
    await page.mouse.move(center, box.y + 90);
    await page.waitForFunction(() => {
      const el = document.querySelector('.rsi-width-handle[data-dragging]');
      if (!el) return false;
      const css = getComputedStyle(el,'::after');
      return css.opacity === '1' && css.width === '2px' && css.height === '72px' &&
        css.backgroundImage.includes('linear-gradient') && Math.abs(parseFloat(css.top) - 90) < 1;
    });
    await capture('glow');
    await page.mouse.up();
    await page.mouse.move(0,0);
    const tabStop = nav.locator('button[tabindex="0"]');
    const settle = () => page.evaluate(() => new Promise(resolve =>
      requestAnimationFrame(() => requestAnimationFrame(() => requestAnimationFrame(resolve)))));
    await page.locator('[data-conversation-scroll]').evaluate(el => { el.scrollTop = el.scrollHeight; });
    await settle();
    for (const tab of ['trajectory', 'chat']) {
      await page.locator('#rsi-tab-' + tab).click();
      await settle();
      const gap = await page.locator('[data-conversation-scroll]').evaluate(el =>
        el.scrollHeight - el.clientHeight - el.scrollTop);
      assert(Math.abs(gap) < 2, tab + ' left ' + gap + ' px below the viewport');
    }
    const current = nav.locator('button[aria-current="true"]');
    const last = await current.getAttribute('data-turn-number');
    assert.equal(last, '200', 'following the end selects the latest turn even with shorter replies above it');
    const repeatedReads = await nav.evaluate(async rail => {
      const scroll = document.querySelector('[data-conversation-scroll]');
      const width = Object.getOwnPropertyDescriptor(HTMLElement.prototype,'offsetWidth').get;
      let reads = 0;
      Object.defineProperty(rail, 'offsetWidth', {configurable:true, get() { reads++; return width.call(this); }});
      try {
        scroll.dispatchEvent(new Event('scroll'));
        await new Promise(requestAnimationFrame);
        return reads;
      } finally {
        delete rail.offsetWidth;
      }
    });
    assert.equal(repeatedReads, 0, 'scroll events at the same end position skip rail measurements');
    await page.setViewportSize({width:1100, height:670});
    await nav.waitFor({state:'detached',timeout:3000});
    await page.setViewportSize({width:1920, height:670});
    await nav.waitFor();
    await settle();
    assert.deepEqual(await current.evaluateAll(rows => rows.map(row => row.dataset.turnNumber)), [last]);
    assert.equal(await tabStop.getAttribute('data-turn-number'), last);
    await capture('restored');
    const transcript = page.locator('[data-conversation-scroll]');
    await page.locator('#rsi-tab-trajectory').click();
    await transcript.evaluate(el => { el.scrollTop = (el.scrollHeight - el.clientHeight) * .75; });
    await settle();
    const anchor = await transcript.evaluate(el => {
      const middle = el.getBoundingClientRect().top + el.clientHeight / 2;
      const rows = [...el.querySelectorAll('[data-entry-id^="question-"]')];
      const row = rows.find(item => item.getBoundingClientRect().top >= middle);
      row?.scrollIntoView({block:'start'});
      return row?.dataset.entryId;
    });
    assert.match(anchor, /^question-1[45]\d$/, 'a real middle-window user row must be mounted');
    await settle();
    await page.locator('#rsi-tab-chat').click();
    await settle();
    const landing = await transcript.evaluate((el, id) => {
      const row = el.querySelector('[data-entry-id="' + id + '"]');
      return row ? row.getBoundingClientRect().top - el.getBoundingClientRect().top : null;
    }, anchor);
    assert(landing !== null && Math.abs(landing) < 2, 'Saved reading position landed at ' + landing);
    await tabStop.focus();
    for (const [key, number] of [['End',200], ['ArrowUp',199], ['Home',1], ['ArrowDown',2]]) {
      await page.keyboard.press(key);
      assert.equal(await mark(number).evaluate(el => el === document.activeElement), true);
      assert.equal(await tabStop.count(), 1);
    }
    const preview = page.locator('.rsi-turn-rail-prompt');
    assert.equal(await preview.textContent(), 'Question 2 for the test…');
    const response = page.locator('.rsi-turn-rail-reply');
    assert.equal((await response.textContent()).length <= 120, true);
    assert.match(await response.textContent(), /^Answer 2 .*…$/);
    if (process.env.RSI_WEB_REPORT) {
      const tooltip = page.locator('.rsi-turn-rail-tooltip');
      await tooltip.screenshot({path:join(process.env.RSI_WEB_REPORT, 'outline-preview-' + locale + '.png')});
    }
    await mark(28).focus();
    await page.keyboard.press('Enter');
    const row = page.locator('.rsi-transcript [data-entry-id="question-27"]');
    await row.waitFor();
    const drift = await page.evaluate(async () => {
      const list = document.querySelector('[data-conversation-scroll]');
      // Allow the initial ResizeObserver delivery, then require a stable landing.
      await new Promise(requestAnimationFrame);
      const offsets = [];
      for (let i = 0; i < 4; i++) {
        await new Promise(requestAnimationFrame);
        const row = list.querySelector('[data-entry-id="question-27"]');
        offsets.push(row?.getBoundingClientRect().top - list.getBoundingClientRect().top);
      }
      return offsets;
    });
    assert(drift.every(y => Math.abs(y) < 3), JSON.stringify(drift));
    assert.equal(await mark(28).getAttribute('aria-current'), 'true');
    await mark(28).focus();
    await page.locator('.rsi-turn-rail-tooltip').getByText('Question 28', {exact:true}).waitFor();
    await capture('jump');
    assert.equal(await nav.locator('[aria-describedby]').count(), 1);
    await page.keyboard.press('Escape');
    assert.equal(await mark(28).evaluate(el => el === document.activeElement), true);
    assert.equal(await nav.locator('[aria-describedby]').count(), 0);
    assert.equal(await page.locator('.rsi-turn-rail-tooltip').isVisible(), false);
    await page.keyboard.press('ArrowUp');
    await page.locator('.rsi-turn-rail-tooltip').getByText('Question 27', {exact:true}).waitFor();
    await page.setViewportSize({width:1440, height:560});
    await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
    const handle = page.locator('.rsi-width-handle[data-side="left"]');
    await nav.waitFor({state:'hidden'});
    await capture('docked');
    assert.equal(await page.locator('.rsi-turn-rail-tooltip').isVisible(), false);
    assert.equal(await nav.getAttribute('data-turn-count'), '200');
    await handle.press('End');
    await nav.waitFor();
    const expanded = await nav.boundingBox();
    assert(expanded.x + expanded.width + 8 <= (await handle.boundingBox()).x);
    await capture('adjusted');
    await page.locator('[data-action="jump-to-latest"]').click();
    await settle();
    assert.equal(await current.getAttribute('data-turn-number'), '200');
    await page.evaluate(() => {
      window.__E2E__.controller.store.setState(s => ({...s, entries: [...s.entries,
        {id:'next', factSeq:401, role:'user', text:'Question 201'},
      ]}));
    });
    await settle();
    assert.equal(await current.getAttribute('data-turn-number'), '201');
    await handle.press('Delete');
    await nav.waitFor({state:'hidden'});
  } finally {
    await page.setViewportSize(initial);
  }
}
