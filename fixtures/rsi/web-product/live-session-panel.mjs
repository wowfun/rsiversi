import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { finishFixture } from './cleanup.mjs';
import { liveFixture } from './live-fixture.mjs';
import { closePaired } from './paired-env.mjs';
import { waitUntil } from './service.mjs';
import {
  connectWithLocalLaunch, isSessionSettled, launchBrowserOptions, registerWorkspace, waitForWorkbench,
} from './workbench-browser.mjs';

const fixture = await liveFixture({ localWeb: true });
const { service, report, model } = fixture;
const wide = { width: 1920, height: 900 };
const narrow = { width: 768, height: 900 };
let browser, failure, phase = 'launch';
try {
  browser = await chromium.launch(launchBrowserOptions());
  const context = await browser.newContext({ locale: 'en', viewport: wide });
  const page = await context.newPage();
  await connectWithLocalLaunch(page, service.launchUrl);
  await registerWorkspace(page, service.workspace);
  await page.reload();
  await waitForWorkbench(page);

  phase = 'live turn';
  const input = page.locator('textarea[name="prompt"]');
  await input.fill('What is seventeen times nineteen? Reply with only the integer.');
  await input.press('Enter');
  const answer = page.locator('.rsi-entry-assistant .rsi-entry-body').filter({ hasText: /^\s*323\s*$/ });
  await answer.waitFor({ timeout: 120_000 });
  const sessionId = await page.locator('.rsi-session-item[data-session-id]').first().getAttribute('data-session-id');
  assert.ok(sessionId);
  await waitUntil(() => isSessionSettled(page, sessionId), 'live turn settlement', 60_000);

  phase = 'panel interaction';
  const panel = page.locator('[data-session-panel]');
  const toggle = page.locator('[data-action="toggle-session-panel"]');
  const dock = panel.and(page.locator('[data-mode="docked"]'));
  const overlay = panel.and(page.locator('[data-mode="overlay"]'));
  const pinned = () => page.evaluate(() => localStorage.getItem('rsi.sessionPanel.pinned'));
  await dock.waitFor();
  assert.equal(await pinned(), null);
  await page.screenshot({ path: join(report, 'docked.png') });
  await toggle.click();
  await panel.waitFor({ state: 'hidden' });
  assert.equal(await pinned(), '0');
  await page.setViewportSize(narrow);
  await toggle.click();
  await overlay.waitFor();
  assert.equal(await pinned(), '0');
  const bounds = await overlay.boundingBox();
  const composer = await page.locator('.rsi-composer').boundingBox();
  assert.ok(bounds.y + bounds.height <= composer.y, 'overlay overlaps the composer');
  assert.ok(await page.locator('[data-action="send-prompt"]').evaluate(el => {
    const rect = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
  }), 'send control is covered');
  await page.screenshot({ path: join(report, 'overlay.png') });
  await page.keyboard.press('Escape');
  await panel.waitFor({ state: 'hidden' });
  assert.equal(await toggle.evaluate(el => el === document.activeElement), true);
  await page.setViewportSize(wide);
  await toggle.click();
  await dock.waitFor();
  assert.equal(await pinned(), null);

  phase = 'durable reopen';
  await context.close();
  await service.restart();
  const reopened = await browser.newPage({ locale: 'en', viewport: wide });
  await connectWithLocalLaunch(reopened, service.launchUrl);
  await reopened.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
  await reopened.locator('.rsi-entry-assistant .rsi-entry-body').filter({ hasText: /^\s*323\s*$/ }).waitFor();
  assert.ok(await isSessionSettled(reopened, sessionId));
  assert.equal(service.provider.requests.length, 0);
  await writeFile(join(report, 'result.json'), JSON.stringify({
    passed: true, model, platform: process.platform, browser: browser.version(), answer: '323',
    reopened_same_session: true, deterministic_provider_calls: service.provider.requests.length,
    docked_viewport: wide, overlay_viewport: narrow, escape_restored_focus: true, send_hit_test: true,
  }, null, 2));
} catch (error) {
  failure = new Error(`Live session panel failed during ${phase}: ${fixture.redact(error.message).replace(/https?:\/\/\S+/g, '[URL]')}`);
  throw failure;
} finally {
  await finishFixture(failure, () => browser?.close(), () => fixture.close(), closePaired);
}
