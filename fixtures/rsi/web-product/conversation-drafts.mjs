import assert from 'node:assert/strict';
import { openComposerFileChooser } from './workbench-browser.mjs';

export async function verifyConversationDrafts(page) {
  const selected = page.locator('.rsi-session-item.is-active');
  const original = await selected.getAttribute('data-session-id');
  assert(original);
  const prompt = page.locator('[data-composer-input]');
  const uploadUrl = '**/api/v2/media/publish-file';
  const release = Promise.withResolvers();
  const intercept = async route => {
    await release.promise;
    await route.continue();
  };
  await page.route(uploadUrl, intercept);
  try {
    const quotes = page.locator('[data-quote-preview]');
    const message = page.locator('[data-text-interaction-source]:visible').last();
    await message.scrollIntoViewIfNeeded();
    await message.evaluate(el => {
      const selection = getSelection();
      selection.selectAllChildren(el);
      el.dispatchEvent(new PointerEvent('pointerup', {bubbles:true}));
    });
    await page.locator('[data-action=quote-selection]').click();
    const readQuote = async () => {
      const preview = quotes.locator('[data-action=preview-quote]');
      await preview.focus();
      const text = await quotes.locator(':popover-open').textContent();
      await preview.press('Escape');
      return text;
    };
    const quoted = await readQuote();
    assert(quoted);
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
    assert.equal(await prompt.evaluate(field => field.value), '');
    assert.equal(await quotes.count(), 0);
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
    assert.equal(await prompt.evaluate(field => field.value), 'Draft for the original conversation');
    assert.equal(await readQuote(), quoted);
    await quotes.locator('[data-action=remove-quote]').click();
    assert.equal(await quotes.count(), 0);
    // Non-current blank rows stay hidden in the sidebar; New Session returns to the same blank and its draft.
    assert.equal(await page.locator(`[data-session-id="${other}"]`).count(), 0);
    await page.locator('[data-action="new-session"]').click();
    await page.waitForFunction(id => document.querySelector('.rsi-session-item.is-active')?.dataset.sessionId === id, other);
    assert.equal(await prompt.evaluate(field => field.value), 'Independent second draft');
    assert.equal(await chip.count(), 0);
    return {upload_status:receipt.status(), uploaded_bytes:file.bytes, isolated_drafts:2};
  } finally {
    release.resolve();
    await page.unroute(uploadUrl, intercept);
  }
}
