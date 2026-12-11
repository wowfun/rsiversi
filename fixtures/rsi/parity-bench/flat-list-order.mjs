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
