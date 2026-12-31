import assert from 'node:assert/strict';
import { join } from 'node:path';

async function selectCards(compact) {
  const fixture = window.__E2E__;
  const {controller} = fixture;
  if (compact) await controller.preferences.setTheme('dark');
  const {mux} = controller;
  const call = mux.call.bind(mux);
  const plugin = 'rsi.notes';
  const source = {url:'https://example.invalid',name:'official', public_key:'fixture-publisher'};
  let installed;
  const review = {operation_id:'operation',source_id:source.name,name:plugin,
    manifest_sha256:'a'.repeat(64),dependency_closure_digests:{'rsi.base':'b'.repeat(64)}};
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
    if (path.endsWith('/conversation-history/16/read') && req.target === 'cards') {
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
    if (path.endsWith('/package-market/status/2/read')) return {
      installed:installed ? [{name:plugin,digest:fixture.version}] : [],
      listing:{source,id:'index-id',packages:[{name:plugin,digest:review.manifest_sha256,selected:installed}]},
    };
    if (path.endsWith('/package-market/review/1/mutation')) return review;
    if (path.endsWith('/package-market/cancel/1/mutation')) return {};
    if (path.endsWith('/package-market/install/2/mutation')) {
      if (JSON.stringify(req) !== JSON.stringify(review)) throw Error("replaced review");
      fixture.writes.push(req.operation_id);
      installed = req.manifest_sha256;
      return {};
    }
    if (path.endsWith('/package-market/remove/2/mutation')) {
      if (req.name !== plugin || req.digest !== installed) throw Error("wrong selection");
      fixture.writes.push("remove");
      installed = undefined;
      return {};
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
    const footer = page.locator('[data-action-card="4"] + [data-turn-tail="one"]');
    await footer.getByRole('button',{name:locale === 'en' ? 'Copy message' : '复制消息'}).click();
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
    assert.equal(await first.locator('select option').count(),4);
    const label = locale === 'en' ? 'Page location' : '页面位置';
    const picker = first.getByRole('combobox', {name:label});
    assert(await first.getByText(label).isVisible(), 'the page location stays visible outside the options');
    const [createY, dismissY] = await first.evaluate(card =>
      ["create-page", "dismiss-card"].map(name => card.querySelector('[data-action="'+name+'"]').getBoundingClientRect().y));
    assert.equal(createY, dismissY);
    await first.scrollIntoViewIfNeeded();
    await shot('placement');
    const original = await picker.elementHandle();
    await picker.press('ArrowDown');
    assert.equal(await picker.inputValue(), 'custom');
    assert(await original.evaluate(el => el === document.activeElement),
      'choosing the written request keeps keyboard focus on the placement picker');
    const draftPage = button(first,'draft-page');
    assert(await draftPage.isDisabled());
    await page.keyboard.press('Tab');
    const request = first.locator('textarea');
    assert(await request.evaluate(el => el === document.activeElement));
    await request.fill('Beside the calendar');
    await shot('written');
    await picker.press('ArrowUp');
    assert.equal(await picker.inputValue(), 'sidebar-right');
    assert(await request.isHidden());
    await page.keyboard.press('ArrowDown');
    assert.equal(await request.inputValue(), 'Beside the calendar');
    await draftPage.click();
    const draft = await page.evaluate(() => {
      const {activeSessionId,draft} = window.__E2E__.controller.store.getSnapshot();
      return {session:activeSessionId, preset:draft.preset?.id, text:draft.text};
    });
    assert.equal(draft.session,null);
    assert.equal(draft.preset,"ptc");
    assert.match(draft.text,/Beside the calendar/);
    await page.evaluate(() => window.__E2E__.controller.selectSession("cards"));
    await button(first,'create-page').waitFor();
    const initialReads = await page.evaluate(() => window.__E2E__.reads);
    assert.equal(initialReads,3,"one decision read per visit to the proposal Session");
    const view = page.locator('.rsi-card-page');
    const pageTitle = 'Garden <b>notes</b>';
    const global = page.locator('[data-panel-open="rsi.action-cards.4"]');
    const tab = page.getByRole('tab',{name:pageTitle,exact:true});
    const panes = () => page.evaluate(() => ['left','main','right'].filter(name =>
      document.querySelector('.rsi-pane-'+name).getClientRects().length));
    for (const slot of ['sidebar-left','page','sidebar-right']) {
      if (!compact && slot === 'sidebar-right') {
        await page.evaluate(() => window.__E2E__.app.dock.selectRightTab({kind:'builtin',tab:'guide'}));
      }
      const before = await panes();
      await first.locator('select').selectOption(slot);
      await button(first,'create-page').press('Enter');
      await view.getByRole('heading',{name:'Spring'}).waitFor();
      assert.equal(await view.getAttribute('data-placement'),slot);
      if (slot === 'sidebar-left') {
        assert.equal(await global.getAttribute('aria-current'), 'page');
        assert.equal(await global.getAttribute('aria-label'), pageTitle);
        assert(await page.locator('.rsi-contributed-panel .rsi-card-page').isVisible());
      } else if (slot === 'page') {
        assert(await page.getByRole('tabpanel',{name:pageTitle}).isVisible());
        assert.deepEqual(await panes(),before);
      } else {
        if (!compact) assert(before.includes('right'));
        assert.deepEqual(await panes(),compact ? [] : before.filter(name => name !== 'right'));
      }
      assert.ok(await view.evaluate(el => el.contains(document.activeElement) && el.scrollWidth <= el.clientWidth));
      await shot(slot === 'sidebar-left' ? 'page' : 'page-'+slot);
      await page.keyboard.press('Escape');
      await view.waitFor({state:'hidden'});
      assert.deepEqual(await panes(),before);
      assert.ok(await button(first,'open-page').evaluate(el => el === document.activeElement));
      if (slot !== 'sidebar-right') {
        if (slot === 'sidebar-left') {
          if (compact) await page.locator('[data-action=toggle-navigation]:visible').click();
          assert(await global.locator('[data-icon=file]').isVisible());
          await global.click();
        } else if (await tab.isVisible()) await tab.click();
        else {
          await page.locator('[data-action=more-views]').click();
          await page.locator('.rsi-view-choices').getByRole('button',{name:pageTitle}).click();
        }
        await view.getByRole('heading',{name:'Spring'}).waitFor();
        await page.keyboard.press('Escape');
        await view.waitFor({state:'hidden'});
      }
      if (slot === 'sidebar-left' && !compact) {
        await page.locator('[data-panel-pin="rsi.action-cards.4"]').click();
        await page.locator('[data-panel-pin="tasks"]').click();
        assert.equal(await page.evaluate(() => localStorage.getItem('rsi.sidebar.pinnedPanels')),null);
        assert(await global.isHidden());
        await button(page, 'more-panels').click();
        await page.locator('[data-panel-pin="tasks"]').click();
      }
      await button(first,'open-page').click();
      await view.waitFor();
      await page.evaluate(() => window.__E2E__.controller.selectSession('sess_a'));
      await view.waitFor({state:'detached'});
      assert.ok((await panes()).includes('main'), 'switching sessions restores the conversation');
      assert.equal(await global.count(),0);
      assert.equal(await tab.count(),0);
      await page.evaluate(() => window.__E2E__.controller.selectSession('cards'));
      await button(first,'open-page').waitFor();
      if (slot === 'sidebar-left') {
        assert.equal(await global.count(),1);
        if (!compact) assert(await global.isVisible(), 'a personal page pin ends when the Session changes');
      } else if (slot === 'page' && !compact) assert.equal(await tab.count(),1);
      await button(first,'undo-card').click();
      await button(first,'create-page').waitFor();
      assert.equal(await global.count(),0);
      assert.equal(await tab.count(),0);
    }
    assert.equal(await page.evaluate(() => window.__E2E__.reads),initialReads + 3,
      "one decision read after reopening each placement");
    await button(second,'review-plugin').press('Enter');
    const dialog = page.locator('.rsi-market-review');
    await dialog.waitFor();
    const cancel = dialog.getByRole('button').first();
    assert(await cancel.evaluate(el => el === document.activeElement), 'cancel is initially focused');
    const status = second.getByRole('status');
    const review = await dialog.innerText();
    for (const expected of ['rsi.notes','official','https://example.invalid','fixture-publisher','rsi.base']) assert.ok(review.includes(expected));
    assert.deepEqual(await page.evaluate(() => window.__E2E__.writes),[]);
    await shot('plugin-review');
    await cancel.click();
    await button(second,'review-plugin').click();
    await button(dialog,'confirm-card').press('Enter');
    await button(second,'undo-card').waitFor();
    await page.evaluate(() => { window.__E2E__.version = 'c'.repeat(64); });
    await button(second,'undo-card').click();
    await status.filter({hasText:locale === 'en' ? 'plugin has changed' : '插件有变化'}).waitFor();
    assert.deepEqual(await page.evaluate(() => window.__E2E__.writes),['operation']);
    await page.evaluate(() => { window.__E2E__.version = 'a'.repeat(64); });
    await button(second,'undo-card').click();
    await cancel.click();
    await button(second,'undo-card').click();
    assert.deepEqual(await page.evaluate(() => window.__E2E__.writes),['operation']);
    await button(dialog,'confirm-card').click();
    await button(second,'review-plugin').waitFor();
    assert.deepEqual(await page.evaluate(() => window.__E2E__.writes),['operation','remove']);
    assert.deepEqual(errors,[]);
  } finally {
    await page.close();
  }
}
