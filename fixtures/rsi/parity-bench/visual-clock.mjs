/** Set only for a static workbench, before its first navigation. */
export async function installVisualClock(page, start) {
  await page.clock.setFixedTime(start);
  // Playwright freezes the browser clock. Both services also send real epoch
  // stamps, which the workbenches format with the local Date accessors.
  // Its performance.timeOrigin is virtual too. Anchor elapsed time to the driver.
  await page.addInitScript(({origin, installed}) => {
    if (window !== window.top) return;
    const fixed = new Date(origin);
    for (const part of ['getFullYear', 'getMonth', 'getDate', 'getDay', 'getHours', 'getMinutes', 'getSeconds']) {
      const read = Date.prototype[part];
      const value = read.call(fixed);
      Date.prototype[part] = function () {
        const at = this.getTime();
        return at > origin && at <= installed + performance.now() ? value : read.call(this);
      };
    }
  }, { origin: start, installed: Date.now() });
}
