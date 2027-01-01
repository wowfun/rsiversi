import assert from 'node:assert/strict';
import {mkdir, readFile} from 'node:fs/promises';
import {join} from 'node:path';
import {liveTurnTerminal, requireProviderUsage} from './evidence.mjs';
import {liveFixture} from './live-fixture.mjs';
import {assistantText} from './model-attempt.mjs';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import { openSidebarSettings,
  chooseDefaultPreset, connectWithDeviceReceipt, createWorkspaceSession, isSessionSettled, launchWorkbenchBrowser, writeBrowserResult,
  readSessionHistory, submitSessionPrompt,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
const live = process.argv.includes('--live');
const target = 'review-copy';
let service, browser, fixture, config;
const configure = async paths => { config = paths.config; };

async function editor(locale, width, colorScheme) {
  const page = await browser.newPage({
    locale, colorScheme, ignoreHTTPSErrors:true, hasTouch:width < 768,
    viewport:{width, height:width < 768 ? 844 : 900}, reducedMotion:'reduce',
  });
  page.setDefaultTimeout(25_000);
  await connectWithDeviceReceipt(page, service.origin, service.register(locale + ' preset author'));
  await openSidebarSettings(page);
  await page.locator('[data-settings-tab="agent-presets"]').click();
  const choice = page.locator('.rsi-preset-roster input:checked:enabled');
  await choice.waitFor();
  const dialog = page.locator('dialog.rsi-preset-document[open]');
  const open = async name => {
    await page.locator('.rsi-preset-roster li').filter({hasText:name}).getByRole('button',{name:/View configuration|查看配置/}).click();
    await dialog.waitFor();
  };
  const capture = async view => {
    const geometry = await dialog.evaluate(element => {
      const r = element.getBoundingClientRect();
      const buttons = [...element.querySelectorAll('button')].filter(b => b.getClientRects().length && !b.closest('[inert]'));
      const touch = matchMedia('(pointer: coarse)').matches;
      const small = touch ? buttons.filter(b => Math.min(b.offsetWidth,b.offsetHeight) < 44).length : 0;
      const clipped = buttons.filter(b => {
        const box = b.getBoundingClientRect();
        return !b.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
      });
      return {fits:r.x >= 0 && r.right <= innerWidth && r.y >= 0 && r.bottom <= innerHeight,
        overflow:element.scrollWidth - element.clientWidth, occluded:clipped.length, small};
    });
    assert.deepEqual(geometry, {fits:true, overflow:0, occluded:0, small:0});
    await page.screenshot({path:join(report, locale + '-' + view + '.png')});
  };
  return {page, choice, dialog, open, capture, toggle:dialog.getByRole('checkbox', {name:/^todo /}),
    save:dialog.getByRole('button', {name:/Save changes|保存更改/}),
    remove:dialog.getByRole('button', {name:/Delete preset|删除预设/})};
}

try {
  if (live) {
    fixture = await liveFixture({configure, foregroundHost:true});
    service = fixture.service;
  } else {
    await mkdir(report);
    service = await startService({binary:paired.binary, assets:paired.assets, report, configure});
  }
  browser = await launchWorkbenchBrowser();
  const first = await editor('en', 1440, 'light');
  await first.open(/^Agent Mode/);
  const original = await first.dialog.locator('pre').textContent();
  assert.match(original, /rsi\.agent\.todo/);
  assert.match(original, /rsi\.agent\.program\.tools/);
  assert.equal(await first.remove.count(), 0);
  await first.capture('readonly');
  const readonly = first.dialog.getByRole('region', {name:/Agent Mode.*TOML/i});
  const close = first.dialog.locator('header').getByRole('button', {name:'Close', exact:true});
  const done = first.dialog.locator('footer').getByRole('button', {name:'Close', exact:true});
  const copy = first.dialog.getByRole('button', {name:'Make a copy'});
  assert(await done.count() && await done.evaluate(b => b === document.activeElement),
    'Read-only source opens with Close as the default footer action');
  await first.page.keyboard.press('Shift+Tab');
  assert(await copy.evaluate(b => b === document.activeElement));
  await first.page.keyboard.press('Tab');
  assert(await done.evaluate(b => b === document.activeElement));
  await first.page.keyboard.press('Tab');
  assert(await close.evaluate(b => b === document.activeElement));
  await first.page.setViewportSize({width:390,height:844});
  assert(await close.evaluate(button => {
    const target = button.getBoundingClientRect();
    const title = button.closest('header').querySelector('h2').getBoundingClientRect();
    const style = getComputedStyle(button);
    const ring = target.left - parseFloat(style.outlineOffset) - parseFloat(style.outlineWidth);
    return button.matches(':focus-visible') && target.width >= 44 && target.height >= 44 && ring >= title.right + 4;
  }), 'Keyboard focus on the touch target must clear the preset heading');
  await first.capture('readonly-narrow');
  await first.page.mouse.move(0,0);
  await first.page.keyboard.press('Tab');
  assert(await readonly.evaluate(b => b === document.activeElement));
  assert(await readonly.evaluate(source => {
    const thumb = node => getComputedStyle(node).getPropertyValue('--rsi-scrollbar-thumb');
    return thumb(source) === thumb(source.closest('dialog.rsi-modal'));
  }), 'Keyboard readers keep the Settings scrollbar without hovering the source');
  await first.page.keyboard.press('ArrowRight');
  await first.page.waitForFunction(() => document.querySelector('.rsi-preset-document pre').scrollLeft > 0);
  await first.page.setViewportSize({width:1440,height:900});
  await first.page.keyboard.press('End');
  await readonly.evaluate(element => {
    if (element.scrollHeight <= element.clientHeight) throw new Error('Expected a scrollable preset');
  });
  await first.page.waitForFunction(() => {
    const source = document.querySelector('.rsi-preset-document pre');
    return source.scrollTop + source.clientHeight >= source.scrollHeight - 1;
  });
  await first.page.keyboard.press('Tab');
  assert(await copy.evaluate(b => b === document.activeElement));
  await first.page.keyboard.press('Enter');
  assert.equal(await done.count(), 0);
  assert(await close.isVisible());
  const id = first.dialog.getByRole('textbox', {name:'New preset ID'});
  await id.fill('../bad');
  assert.equal(await id.evaluate(input => input.validity.valid), false);
  await id.fill(target);
  await first.dialog.getByRole('button', {name:'Create copy'}).click();
  await first.toggle.waitFor();
  const path = join(config, 'agent-presets', target, 'agent.profile.toml');
  assert.equal(await readFile(path, 'utf8'), original);
  assert(await first.toggle.isChecked());
  assert(await first.save.isDisabled());
  assert.equal(await first.dialog.getByRole('checkbox', {name:/^files /}).count(), 0);
  const stale = await editor('zh-CN', 390, 'dark');
  await stale.open(target);
  assert(await stale.toggle.isChecked());
  await first.capture('visual');
  await stale.capture('visual');
  const switches = first.dialog.locator('.rsi-preset-switches');
  const plugin = await first.toggle.elementHandle();
  const text = first.dialog.locator('textarea');
  await switches.evaluate(el => { el.scrollTop = 120; });
  const toml = first.dialog.getByRole('button', {name:'TOML'});
  await toml.click();
  await text.evaluate(el => { el.scrollTop = 140; });
  await first.dialog.getByRole('button', {name:'Plugins'}).click();
  assert(await plugin.evaluate(el => el.isConnected), 'unchanged switches survive a mode change');
  assert.equal(await switches.evaluate(el => el.scrollTop), 120);
  await toml.click();
  assert.equal(await text.evaluate(el => el.scrollTop), 140);
  assert(await first.save.isDisabled());
  await first.dialog.getByRole('button', {name:'Plugins'}).click();
  await first.toggle.press('Space');
  await toml.click();
  await text.waitFor();
  const draft = await text.inputValue();
  assert.match(draft, /plugin = "rsi\.agent\.todo"\nenabled = false/);
  await text.fill('[invalid');
  await first.save.click();
  await first.dialog.getByRole('status').filter({hasText:'Check the TOML'}).waitFor();
  assert.equal(await readFile(path, 'utf8'), original);
  await text.fill('# Revision test\n' + draft);
  await first.capture('toml');
  await first.dialog.getByRole('button', {name:'Plugins'}).click();
  await first.toggle.waitFor();
  assert.equal(await first.toggle.isChecked(), false);
  await first.save.click();
  await first.dialog.waitFor({state:'hidden'});
  const saved = await readFile(path, 'utf8');
  assert.equal(saved, '# Revision test\n' + draft);
  await stale.remove.click();
  assert.equal(await stale.dialog.locator('.rsi-preset-modes[inert], .rsi-preset-body[inert]').count(), 2);
  assert(await stale.dialog.getByRole('button', {name:'取消'}).evaluate(b => b === document.activeElement));
  await stale.capture('confirm');
  await stale.remove.click();
  await stale.dialog.getByRole('status').filter({hasText:'源文件已更改'}).waitFor();
  assert.equal(await readFile(path, 'utf8'), saved);
  await stale.capture('stale');
  await stale.dialog.getByRole('button', {name:'重新加载源文件'}).click();
  await stale.toggle.waitFor();
  assert.equal(await stale.toggle.isChecked(), false);
  await stale.dialog.getByRole('button', {name:'TOML'}).click();
  const reloaded = stale.dialog.locator('textarea');
  await reloaded.waitFor();
  assert.equal(await reloaded.inputValue(), saved);
  await stale.capture('toml');
  await stale.page.keyboard.press('Escape');
  await chooseDefaultPreset(first.page, target);
  assert.equal(await first.choice.inputValue(), target);
  assert.equal(service.provider.requests.length, 0);
  await Promise.all([first.page.close(), stale.page.close()]);
  await service.restart();
  const reopened = await editor('en', 1440, 'light');
  assert.equal(await reopened.choice.inputValue(), target);
  const {sessionId, header} = await createWorkspaceSession(reopened.page, service.workspace);
  assert.equal(header.agent_preset_id, target);
  const prompt = 'Reply with only PRESET_OK. Do not call any tools.';
  await submitSessionPrompt(reopened.page, sessionId, prompt);
  await waitUntil(() => isSessionSettled(reopened.page, sessionId), 'turn in authored preset', 90_000);
  const facts = (await readSessionHistory(reopened.page, sessionId)).facts.map(f => ({seq:f.seq, ...f.body ?? f}));
  const terminal = liveTurnTerminal(facts, prompt, -1);
  assert.equal(terminal?.outcome.status, 'completed');
  const usage = live ? requireProviderUsage(facts) : [];
  if (live) {
    assert.match(assistantText(facts), /PRESET_OK/);
    assert.equal(service.provider.requests.length, 0);
  } else assert(service.provider.requests.length > 0);
  await reopened.open(target);
  assert.equal(await reopened.toggle.isChecked(), false);
  await reopened.remove.click();
  await reopened.page.keyboard.press('Escape');
  assert.equal(await readFile(path, 'utf8'), saved);
  await reopened.remove.click();
  await reopened.remove.click();
  await reopened.dialog.waitFor({state:'hidden'});
  await reopened.page.locator('.rsi-preset-roster input[value="ptc"]:checked:enabled').waitFor();
  await assert.rejects(readFile(path), {code:'ENOENT'});
  await writeBrowserResult(join(report, 'result.json'), browser, {
    platform:process.platform, live, source:'ptc', target,
    invalid_rejected:true, stale_delete_rejected:true, restart_default:header.agent_preset_id,
    todo_enabled:false, turn:terminal.outcome.status, after_delete:await reopened.choice.inputValue(),
    authoring_provider_requests:0, fixture_requests:service.provider.requests.length,
    usage:usage.map(({input_tokens,output_tokens}) => ({input_tokens,output_tokens})),
  });
} catch (error) {
  if (fixture) throw new Error(fixture.redact(error));
  throw error;
} finally {
  try { await browser?.close(); }
  finally {
    try { if (fixture) await fixture.close(); else await service?.close(); }
    finally { await closePaired(); }
  }
}
