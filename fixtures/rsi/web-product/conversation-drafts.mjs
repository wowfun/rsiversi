import assert from 'node:assert/strict';
import { openComposerFileChooser } from './workbench-browser.mjs';

export async function verifyConversationDrafts(page) {
  const selected = page.locator('.rsi-session-item.is-active');
  const original = await selected.getAttribute('data-session-id');
  assert(original);
  const prompt = page.locator('textarea[name="prompt"]');
  const uploadUrl = '**/api/v2/media/publish-file';
  const release = Promise.withResolvers();
  const intercept = async route => {
    await release.promise;
    await route.continue();
  };
  await page.route(uploadUrl, intercept);
  try {
    await prompt.fill('Draft for the original conversation');
    const started = page.waitForRequest(uploadUrl);
    await (await openComposerFileChooser(page)).setFiles({
      name:'original-only.txt', mimeType:'text/plain', buffer:Buffer.from('original only'),
    });
    assert.equal((await started).headers()['x-rsi-session-id'], original);
    await page.locator('[data-action="new-session"]').click();
    await page.waitForFunction(id => {
      const selected = document.querySelector('.rsi-session-item.is-active');
      return selected && selected.dataset.sessionId !== id;
    }, original);
    const other = await selected.getAttribute('data-session-id');
    assert.equal(await prompt.inputValue(), '');
    await prompt.fill('Independent second draft');
    const response = page.waitForResponse(uploadUrl);
    release.resolve();
    const receipt = await response;
    assert.equal(receipt.status(), 200);
    const file = await receipt.json();
    const chip = page.locator('.rsi-chip').filter({hasText:'original-only.txt'});
    assert.equal(await chip.count(), 0);
    await page.locator(`[data-session-id="${original}"]`).click();
    await chip.waitFor();
    assert.equal(await prompt.inputValue(), 'Draft for the original conversation');
    await page.locator(`[data-session-id="${other}"]`).click();
    assert.equal(await prompt.inputValue(), 'Independent second draft');
    assert.equal(await chip.count(), 0);
    return {upload_status:receipt.status(), uploaded_bytes:file.bytes, isolated_drafts:2};
  } finally {
    release.resolve();
    await page.unroute(uploadUrl, intercept);
  }
}
