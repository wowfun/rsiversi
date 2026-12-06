/** Open the first-use workbench with its workspace restored in the current browser context. */
export async function openIdleWorkbench(page, url, native, firstVisit) {
  await page.goto(url, {waitUntil:'domcontentloaded'})
    .catch(error => {
      const reason = page.isClosed() ? 'page closed' : error.name === 'TimeoutError'
        ? 'timeout' : /net::ERR_[A-Z0-9_]+/.exec(error.message)?.[0] ?? 'request failed';
      throw Error(`Shell navigation failed (${reason})`);
    });
  if (!native) {
    if (firstVisit) await page.getByRole('button', {name:/^(Continue|继续)$/}).click();
    await page.getByRole('heading', {name:/^(Get started|开始使用|开始设置)$/}).waitFor();
    await page.getByRole('button', {name:/^(Close|关闭)$/}).click();
  }
  const composer = page.locator(native ? '.rsi-composer-input' : '[data-input-scroll] [data-placeholder]');
  await composer.waitFor({state:'visible'});
  const workspace = native
    ? page.locator('[data-action="select-blank-workspace"]')
    : page.locator('[class*="_composerHero"] button').filter({hasText:/^(Default workspace|默认工作区)$/});
  await workspace.waitFor({state:'visible'});
  const label = await (native ? workspace.locator('option:checked') : workspace).innerText();
  return {composer, workspace:label.trim()};
}
