import assert from 'node:assert/strict';
import { waitUntil } from '../web-product/service.mjs';

export async function sendReferenceSeed(editor, send, text) {
  await editor.fill(text);
  await waitUntil(async () => {
    const draft = (await editor.innerText()).trim();
    if (draft === text) return send.isEnabled();
    assert.equal(draft, '', 'reference changed the unsent seed');
    await editor.fill(text);
    return false;
  }, 'reference seed ready to send');
  await send.click();
}

export async function navigateShell(page, url) {
  await page.goto(url, {waitUntil:'domcontentloaded'})
    .catch(error => {
      const reason = page.isClosed() ? 'page closed' : error.name === 'TimeoutError'
        ? 'timeout' : /net::ERR_[A-Z0-9_]+/.exec(error.message)?.[0] ?? 'request failed';
      throw Error(`Shell navigation failed (${reason})`);
    });
}

/** Open the first-use workbench with its workspace restored in the current browser context. */
export async function openIdleWorkbench(page, url, native, firstVisit) {
  await navigateShell(page, url);
  if (native) {
    const welcome = page.getByRole('dialog', {name:/^(Welcome to RSIversi|欢迎使用 RSIversi)$/});
    await welcome.getByRole('button', {name:/^(Later|稍后)$/}).click();
  } else {
    if (firstVisit) await page.getByRole('button', {name:/^(Continue|继续)$/}).click();
    await page.getByRole('heading', {name:/^(Get started|开始使用|开始设置)$/}).waitFor();
    await page.getByRole('button', {name:/^(Close|关闭)$/}).click();
  }
  const composer = page.locator(native ? '.rsi-composer-input' : '[data-input-scroll] [data-placeholder]');
  await composer.waitFor({state:'visible'});
  const workspace = await waitForDefaultWorkspace(page, native);
  return {composer, workspace};
}

export async function waitForDefaultWorkspace(page, native = false) {
  const workspace = native
    ? page.locator('[data-action="select-blank-workspace"]')
    : page.getByRole('button', {name:/^(Choose workspace|选择工作区)$/})
      .filter({hasText:/^(Default workspace|默认工作区)$/});
  await workspace.waitFor({state:'visible'});
  return (await workspace.innerText()).trim();
}
