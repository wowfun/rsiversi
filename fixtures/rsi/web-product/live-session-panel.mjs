import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { finishFixture } from './cleanup.mjs';
import { liveFixture } from './live-fixture.mjs';
import { closePaired } from './paired-env.mjs';
import { waitUntil } from './service.mjs';
import {
  connectWithLocalLaunch, isSessionSettled, launchBrowserOptions, protocols, fixtureDefaultWorkspace, rsiApi, waitForWorkbench,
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
  await fixtureDefaultWorkspace(page, service.home);

  phase = 'live turn';
  const input = page.locator('[data-composer-input]');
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
  const metricRead = await rsiApi(page, protocols.session, 'session', 'metrics', 2, 'read',
    { target: sessionId, input: null });
  assert.equal(metricRead.status, 200, 'settled session metrics HTTP status');
  const summary = metricRead.body.body.summary;
  assert.equal(metricRead.body.body.complete, true);
  assert.ok(summary.attempts > 0 && summary.attempts === summary.reported_attempts);
  const {tokens, timing} = summary;
  const total = tokens.input_tokens + tokens.output_tokens;
  const checkUsage = async (view, name) => {
    const dock = view.locator('[data-slot="conversation.composer.dock"]');
    const session = dock.locator('[data-composer-stat="usage"] button');
    const activity = dock.locator('[data-composer-stat="activity"] button');
    if (timing.decode_ms > 0) {
      const speed = timing.decode_output_tokens / timing.decode_ms * 1000;
      const rate = speed >= 10 ? Math.round(speed) : Math.round(speed * 10) / 10;
      assert.equal((await activity.textContent()).split(' · ').at(-1), rate + ' tok/s');
    }
    if (tokens.cache_read_tokens != null && tokens.input_tokens > 0) {
      const ratio = tokens.cache_read_tokens / tokens.input_tokens * 100;
      const label = (await session.textContent()).split(' · ').at(-1);
      assert.match(label, /^Cache hit \d+(?:\.\d+)?%$/);
      if (ratio < 100 && Math.round(ratio) === 100) {
        const observed = parseFloat(label.slice("Cache hit ".length));
        assert.ok(observed < 100 && Math.abs(observed - ratio) <= .05);
      } else assert.equal(label, 'Cache hit ' + Math.round(ratio) + '%');
    }
    const expected = [total, tokens.input_tokens, tokens.cache_read_tokens, tokens.cache_write_tokens,
      tokens.output_tokens, tokens.reasoning_tokens].filter(n => n != null).map(n => n.toLocaleString('en'));
    const popup = view.locator('.rsi-stat-popup:popover-open');
    for (const control of [session, view.locator('[data-action="turn-usage"]')]) {
      await control.press('Enter');
      await popup.waitFor();
      assert.deepEqual((await popup.locator('dd').allTextContents()).slice(0, expected.length), expected);
      await view.keyboard.press('Escape');
      await popup.waitFor({state:'hidden'});
      assert.ok(await control.evaluate(element => element === document.activeElement));
    }
    await session.click();
    await popup.waitFor();
    await view.screenshot({path:join(report,name + '-usage.png')});
    await view.keyboard.press('Escape');
  };
  await checkUsage(page, 'settled');
  const used = summary.last_context.input_tokens;
  const capacity = summary.last_context.description.profile.context_window_tokens;
  assert.ok(used > 0 && capacity >= used);
  const percent = Math.round(used / capacity * 100);
  const reading = percent === 0 ? '<1' : percent === 100 && used < capacity ? '>99' : String(percent);
  const details = page.locator('[data-action=session-details]');
  assert.equal(await details.getAttribute('aria-expanded'), 'false');
  assert.equal(await dock.locator('[data-mcp-summary]').count(), 0);
  await page.screenshot({path:join(report, 'compact.png')});
  await details.press('Enter');
  assert.equal(await details.getAttribute('aria-expanded'), 'true');
  await dock.locator(`[data-context-percent="${reading}"]`).waitFor();
  const counts = used.toLocaleString('en') + ' / ' + capacity.toLocaleString('en');
  assert.equal(await dock.locator('[data-context-percent]').textContent(), counts + ' (' + reading + '%)');
  const cacheRead = tokens.cache_read_tokens;
  const expectedTotals = [tokens.input_tokens, tokens.output_tokens, tokens.reasoning_tokens, cacheRead]
    .filter(n => n != null).map(n => n.toLocaleString('en'));
  assert.deepEqual(await dock.locator('[data-panel-section="usage"] .rsi-session-panel-val').allTextContents(), expectedTotals);
  const catalog = await rsiApi(page, protocols.api, 'connection', 'operations', 1, 'read', {});
  assert.equal(catalog.status, 200, 'Host operation catalog HTTP status');
  const mcpOperations = catalog.body.filter(({protocol, id}) =>
    protocol.name === protocols.configuration.name && protocol.version === protocols.configuration.version &&
    id.domain === 'mcp-configuration').map(({id}) => id.name + '/' + id.version);
  for (const operation of ['status/1','refresh/2','credential-status/1','credential-set/1','credential-unset/1','oauth-start/1','oauth-cancel/1','oauth-wait/1']) {
    assert.ok(mcpOperations.includes(operation), 'standard Host must publish MCP ' + operation);
  }
  if (process.platform === 'win32') assert(!mcpOperations.some(name => name.startsWith('ssh-')));
  const mcp = await rsiApi(page, protocols.configuration, 'mcp-configuration', 'status', 1, 'read', {});
  assert.equal(mcp.status, 200, 'published MCP status HTTP status');
  const mcpServers = mcp.body.servers.length;
  assert.equal(mcpServers, 0, 'the isolated profile has no configured MCP servers');
  await dock.getByText('No MCP servers configured', { exact: true }).waitFor();
  assert.equal(await pinned(), null);
  await page.screenshot({ path: join(report, 'docked.png') });
  await toggle.click();
  await panel.waitFor({ state: 'hidden' });
  assert.equal(await pinned(), '0');
  await page.setViewportSize(narrow);
  await toggle.click();
  await overlay.waitFor();
  assert.equal(await pinned(), '0');
  assert.equal(await details.getAttribute('aria-expanded'), 'false');
  const meter = page.getByRole('button', {name: `${reading}% of context used`, exact:true});
  await meter.click();
  const popup = page.locator('.rsi-stat-popup:popover-open');
  await popup.waitFor();
  const {system, tools, messages} = summary.last_context.composition;
  const weights = [system, tools, messages];
  const totalBytes = system + tools + messages;
  assert.ok(totalBytes > 0);
  assert.deepEqual(await popup.locator('dd:not([aria-hidden])').allTextContents(), [counts,
    ...weights.map(bytes => '≈' + Math.round(used * bytes / totalBytes).toLocaleString('en'))]);
  assert.equal(await details.getAttribute('aria-expanded'), 'false');
  await page.screenshot({path:join(report,'context.png')});
  const focused = control => control.evaluate(el => el === document.activeElement);
  await page.keyboard.press('Escape');
  await popup.waitFor({state:'hidden'});
  assert.ok(await focused(meter));
  assert.ok(await overlay.isVisible());
  await details.click();
  await overlay.locator(`[data-context-percent="${reading}"]`).waitFor();
  assert.equal(await details.getAttribute('aria-expanded'), 'true');
  const bounds = await overlay.boundingBox();
  const composer = await page.locator('.rsi-composer').boundingBox();
  assert.ok(bounds.y + bounds.height <= composer.y, 'overlay overlaps the composer');
  assert.ok(await page.locator('[data-action="send-prompt"]').evaluate(el => {
    const rect = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2));
  }), 'send control is covered');
  await page.screenshot({ path: join(report, 'overlay.png') });
  phase = 'Escape from the context meter';
  await meter.focus();
  await page.keyboard.press('Escape');
  await panel.waitFor({ state: 'hidden' });
  assert(await focused(meter), 'dismissal must preserve focus outside the panel');
  phase = 'Escape from inside the panel';
  await toggle.press('Enter');
  await overlay.waitFor();
  await details.focus();
  assert(await focused(details), 'folder action did not receive focus');
  await page.keyboard.press('Escape');
  await panel.waitFor({ state: 'hidden' });
  assert(await focused(toggle), 'dismissal must return panel focus to its toggle');
  await page.setViewportSize(wide);
  await toggle.click();
  await dock.waitFor();
  assert.equal(await pinned(), null);

  phase = 'durable reopen';
  await context.close();
  await service.restart();
  const reopened = await browser.newPage({ locale: 'en', viewport: { width: 1280, height: 900 } });
  await connectWithLocalLaunch(reopened, service.launchUrl);
  await waitForWorkbench(reopened);
  await reopened.locator(`.rsi-session-item[data-session-id="${sessionId}"]`).click();
  await reopened.locator('.rsi-entry-assistant .rsi-entry-body').filter({ hasText: /^\s*323\s*$/ }).waitFor();
  assert.ok(await isSessionSettled(reopened, sessionId));
  await reopened.locator('[data-session-panel]').waitFor({ state: 'hidden' });
  await reopened.getByRole('button', {name: `${reading}% of context used`, exact: true}).waitFor();
  await checkUsage(reopened, 'reopened');
  assert.equal(service.provider.requests.length, 0);
  await writeFile(join(report, 'result.json'), JSON.stringify({
    passed: true, model, platform: process.platform, browser: browser.version(), answer: '323',
    keyboard_disclosure: true, independent_meter: true, context_weights: weights, context_percent: percent, context_reading: reading + '%', cached_input_reported: cacheRead > 0, mcp_status_published: true, configured_mcp_servers: mcpServers,
    reopened_same_session: true, reopened_composer_meter: true, deterministic_provider_calls: service.provider.requests.length,
    exact_usage_before_and_after_restart: true, total_tokens: total, attempts: summary.attempts,
    speed_checked: timing.decode_ms > 0, cache_hit_checked: tokens.cache_read_tokens != null && tokens.input_tokens > 0,
    docked_viewport: wide, overlay_viewport: narrow, escape_restored_focus: true, meter_retained_focus: true, send_hit_test: true,
  }, null, 2));
} catch (error) {
  failure = new Error(`Live session panel failed during ${phase}: ${fixture.redact(error.message).replace(/https?:\/\/\S+/g, '[URL]')}`);
  throw failure;
} finally {
  await finishFixture(failure, () => browser?.close(), () => fixture.close(), closePaired);
}
