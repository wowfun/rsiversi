import assert from 'node:assert/strict';
import { join } from 'node:path';

async function selectCards(compact) {
  const fixture = window.__E2E__;
  const {controller, wsA} = fixture;
  if (compact) await controller.preferences.setTheme('dark');
  const {mux} = controller;
  const call = mux.call.bind(mux);
  const plugin = 'rsi.notes';
  const target = {root:wsA, profile:'current', leaf:'notes'};
  const page = {action:'create_personalized_page',title:'Garden <b>notes</b>',brief:'Keep these dates handy.',
    details:{slot:'sidebar-right',initialContent:'## Spring\n\nCheck the seedlings.'}};
  const recommendation = {action:'enable_official_plugin',title:'Use Notes', brief:'Save a reminder for the next visit.',
    details:{name:plugin}};
  const answer = card => 'My suggestion\n~~~action-card\n' + JSON.stringify(card) + '\n~~~';
  const turn = {admitted_ms:0,end:{status:"completed",at_ms:1234},started:1,settled:1};
  fixture.writes = [];
  fixture.reads = 0;
  fixture.version = 'a'.repeat(64);
  let view = {revision:0,state:{producers:{}}};
  mux.call = async (path, req, signal) => {
    if (path.endsWith('/conversation-history/14/read') && req.target === 'cards') {
      return {target:req.target,body:{is_root:true,durable_control_seq:0,durable_seq:16,running:false,
        last_terminal_turn:'two',turn_usage:{one:turn,two:turn},entries:[
          {role:'user',text:'When should I check the garden?',turn_id:'one',fact_seq:1},
          {role:'assistant',text:answer(page),turn_id:'one',effect_id:'a1',fact_seq:4},
          {role:'user',text:'How can I keep track?',turn_id:'two',fact_seq:6},
          {role:'assistant',text:answer(recommendation),turn_id:'two',effect_id:'a2',fact_seq:8},
        ]}};
    }
    if (path.endsWith('/plugin-records/1/read')) {
      fixture.reads++;
      return {target:req.target,body:view};
    }
    if (path.endsWith('/append-plugin-records/1/mutation')) {
      const {producer,checkpoint,expected_revision} = req.input;
      if (expected_revision !== view.revision) return {target:req.target,body:{status:'conflict',view}};
      view = {revision:view.revision+1,state:{producers:{[producer]:{checkpoint}}}};
      return {target:req.target,body:{status:'committed',view}};
    }
    if (path.includes('/profile-leaves/catalog/')) return {root:wsA,selected:target.profile,profiles:[target.profile],
      leaves:req.profile ? [{target,plugin,enabled:false,allowed:['enable','disable']}] : [],next:null};
    const previewFor = (enabled, digest, hostEpoch = 'epoch') => ({
      target, plugin, previous_version: digest, digest,
      host_epoch: hostEpoch, previous_enabled: !enabled, enabled, effective_enabled: enabled,
    });
    if (path.includes('/profile-leaves/preview/')) return previewFor(req.change.enabled, fixture.version);
    if (path.includes('/profile-leaves/commit/')) {
      fixture.writes.push(req.change.enabled);
      const preview = previewFor(req.change.enabled, req.digest, req.host_epoch);
      fixture.version = 'b'.repeat(64);
      return {preview, outcome:{state:'saved',application:'applied',version:fixture.version,directory_synced:true}};
    }
    return call(path,req,signal);
  };
  await controller.selectSession('cards');
  return answer(page);
}

export async function checkActionCards(context, origin, locale, compact) {
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.setDefaultTimeout(6_000);
  try {
    if (!compact) await page.setViewportSize({width:1440,height:900});
    await page.goto(origin+'/workbench');
    await page.waitForFunction(() => window.__E2E__?.controller.preferences.store.getSnapshot().version);
    await page.evaluate(() => window.__E2E__.controller.preferences.setOption("action_cards_enabled",false));
    const source = await page.evaluate(selectCards, compact);
    await page.locator('.rsi-entry-assistant').first().getByText(/create_personalized_page/).first().waitFor();
    assert.equal(await page.locator("[data-action-card]").count(),0);
    assert.equal(await page.evaluate(() => window.__E2E__.reads),0);
    await page.evaluate(() => window.__E2E__.controller.preferences.setOption("action_cards_enabled",true));
    const first = page.locator('[data-action-card="4"]');
    const second = page.locator('[data-action-card="8"]');
    const button = (card, name) => card.locator('[data-action="'+name+'"]');
    const shot = async name => {
      if (process.env.RSI_WEB_REPORT) await page.screenshot({path:join(process.env.RSI_WEB_REPORT,
        name+'-'+locale+(compact ? '-touch.png' : '-desktop.png'))});
    };
    await button(first,'create-page').waitFor();
    const unrelated = await button(second,'review-plugin').elementHandle();
    assert.equal(await first.locator('h3').innerText(), 'Garden <b>notes</b>');
    const reply = page.locator('.rsi-entry-assistant').first();
    assert.equal(await reply.locator('.rsi-entry-body').innerText(), 'My suggestion');
    await reply.getByRole('button',{name:locale === 'en' ? 'Copy message' : '复制消息'}).click();
    assert.equal(await page.evaluate(() => window.__E2E__.copied),source);
    assert.ok(await first.evaluate((card,min) => card.scrollWidth <= card.clientWidth &&
      [...card.querySelectorAll('button,select')].every(el => el.offsetHeight >= min), compact ? 44 : 36));
    await button(first,'dismiss-card').click();
    await button(first,'restore-card').waitFor();
    assert.ok(await unrelated.evaluate(el => el.isConnected), 'a decision preserves the other card');
    assert.equal(await page.evaluate(() => window.__E2E__.reads),1);
    await page.evaluate(async () => {
      const {controller} = window.__E2E__;
      await controller.selectSession('sess_a');
      await controller.selectSession('cards');
    });
    await button(first,'restore-card').click();
    await first.locator('select').selectOption(compact ? 'page' : 'sidebar-left');
    await button(first,'create-page').press('Enter');
    const view = page.locator('.rsi-card-page');
    await view.getByRole('heading',{name:'Spring'}).waitFor();
    assert.equal(await view.getAttribute('data-placement'),compact ? 'page' : 'sidebar-left');
    assert.ok(await view.evaluate(el => el.contains(document.activeElement) && el.scrollWidth <= el.clientWidth));
    await shot('page');
    await page.keyboard.press('Escape');
    await view.waitFor({state:'hidden'});
    assert.ok(await button(first,'open-page').evaluate(el => el === document.activeElement));
    await button(first,'undo-card').click();
    await button(first,'create-page').waitFor();
    assert.equal(await page.evaluate(() => window.__E2E__.reads),2);
    await button(second,'review-plugin').press('Enter');
    await button(second,'confirm-card').waitFor();
    assert.ok(await button(second,'confirm-card').evaluate(el => {
      const bounds = el.getBoundingClientRect();
      return el === document.activeElement && bounds.bottom + 4 <= el.closest('.rsi-transcript').getBoundingClientRect().bottom;
    }), 'the focus indicator fits above the composer');
    const status = second.getByRole('status');
    const review = await status.innerText();
    for (const expected of ['rsi.notes','current','notes']) assert.ok(review.includes(expected));
    assert.deepEqual(await page.evaluate(() => window.__E2E__.writes),[]);
    await shot('plugin-review');
    await button(second,'cancel-card').click();
    await button(second,'review-plugin').click();
    await button(second,'confirm-card').press('Enter');
    await button(second,'undo-card').waitFor();
    await page.evaluate(() => { window.__E2E__.version = 'c'.repeat(64); });
    await button(second,'undo-card').click();
    await status.filter({hasText:locale === 'en' ? 'profile has changed' : '配置集已变化'}).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__E2E__.writes),[true]);
    assert.deepEqual(errors,[]);
  } finally {
    await page.close();
  }
}
