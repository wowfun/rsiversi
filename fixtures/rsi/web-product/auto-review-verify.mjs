import assert from 'node:assert/strict';
import {existsSync} from 'node:fs';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {cleanupAll} from './cleanup.mjs';
import {liveTurnTerminal} from './evidence.mjs';
import {liveLimits, readDeepseekKey} from './live-limits.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  configureDeepSeek, connectWithLocalLaunch, attachSession, fixtureDefaultWorkspace, launchBrowserOptions,
  openWorkspaceSession, protocols, readHostSettings, switchAutoReview, readSessionHistory, rsiApi, submitSessionPrompt, waitForWorkbench,
} from './workbench-browser.mjs';

const [binary, assets, report, flag] = process.argv.slice(2);
const live = flag === '--live';
assert(live || !flag);
const errors = [];
const decisions = [];
const fixture = {
  review(messages) {
    const line = messages.findLast(message => message.startsWith('Judge only the pending calls '));
    const [,from,through] = line.match(/calls (\d+) through (\d+)/);
    decisions.push({mode:fixture.mode,from:+from,through:+through});
    if (fixture.mode === 'fallback') return;
    return Array.from({length:through-from+1}, (_,i) => {
      const deny = fixture.mode === 'deny' && i === 1;
      return {index:Number(from)+i, risk:'low',userApproval:'direct',outcome:deny?'deny':'allow',
        ...(deny && {rationale:'The second call is outside the requested scope.'})};
    });
  },
};
let service, page, browser, config;
await mkdir(report,{recursive:true});
const shot = name => page.screenshot({path:join(report,name+'.png')});
async function expand(number) {
  const rows = page.locator('[data-turn-number="'+number+'"]');
  for (const action of ['toggle-turn-fold','toggle-step-fold']) {
    const folds = rows.locator('[data-action="'+action+'"][aria-expanded=false]');
    while (await folds.count()) await folds.first().click();
  }
}
try {
  const model = process.env.RSI_LIVE_MODEL;
  if (live) assert(process.env.RSI_LIVE_ENV_FILE && model);
  service = await startService({
    binary,assets,report,localWeb:true,defaultWorkspace:true,cleanHome:live,scriptedTurn:live ? undefined : fixture,
    deepseekKey:live ? await readDeepseekKey(process.env.RSI_LIVE_ENV_FILE) : undefined,
    networkProxy:live ? process.env.RSI_LIVE_PROXY : undefined,
    configure: async paths => {
      config = paths.config;
      if (live) assert(!existsSync(join(config,"rsi.toml")));
    },
  });
  browser = await chromium.launch(launchBrowserOptions());
  page = await browser.newPage({locale:'en-US',viewport:{width:1340,height:910}});
  page.setDefaultTimeout(15000);
  page.on('pageerror',e=>errors.push(e.message));
  await connectWithLocalLaunch(page,service.launchUrl);
  if (live) await page.getByRole('button',{name:'Later',exact:true}).click();
  const workspace = await fixtureDefaultWorkspace(page,service.home);
  assert(!await page.locator('.rsi-preset-trigger').isVisible());
  await shot('blank');
  if (live) await configureDeepSeek(page,model,liveLimits());
  await writeFile(join(service.workspace,'proof.txt'),'orchid-5729\n');
  const editor = page.locator('[data-composer-input]');
  const leave = page.getByRole('button',{name:'Leave plan mode'});
  await page.locator('button[data-action=new-session]').click();
  await page.locator('[data-action=conversation-actions]').waitFor();
  await editor.fill('/plan');
  await page.getByRole('option',{name:/\/plan\b/}).click();
  await page.locator('[data-command-pill=plan]').waitFor();
  await page.locator('[data-action=send-prompt]').click();
  await leave.waitFor();
  const plan = 'For planning only, use the read tool directly to inspect proof.txt. Reply with just its contents. Do not edit files or propose changes.';
  Object.assign(fixture,{seed:plan,tool:{name:"read",input:{file_path:"proof.txt"}}});
  await editor.fill(plan);
  await editor.press('Enter');
  const sessionId = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
  const history = async () => (await readSessionHistory(page,sessionId)).facts.map(f=>f.body??f);
  const {header} = await attachSession(page,sessionId);
  assert.equal(header.agent_preset_id,'ptc');
  const done = async prompt => {
    const facts = await history();
    const terminal = liveTurnTerminal(facts,prompt,0);
    if (!terminal) return;
    assert.equal(terminal.outcome.status,'completed',terminal.outcome.code);
    return facts.filter(f=>f.turn_id===terminal.turn_id);
  };
  const timeout = live ? 150000 : 30000;
  const interval = live ? 750 : 100;
  let planFacts;
  await waitUntil(async () => (planFacts = await done(plan)),"plan turn",timeout,interval);
  assert(planFacts.some(e=>e.type==="tool_intent" && e.name==="read"));
  assert(planFacts.some(e=>e.type==="tool_result" && !e.result.is_error && JSON.stringify(e.result).includes("orchid-5729")));
  await expand(1);
  await shot("plan-read");
  await leave.click();
  await leave.waitFor({state:"hidden"});
  assert.deepEqual(await readHostSettings(page, 'rsi.auto-review'),{enabled:false,safe_calls:true});
  await switchAutoReview(page, true);
  await page.locator('input[name=safe_calls]').uncheck();
  await waitUntil(async () => !(await readHostSettings(page, 'rsi.auto-review')).safe_calls,'require review');
  await shot('enabled');
  await page.locator('[data-mine-group=experimental] .rsi-mine-more-btn').click();
  await page.locator('[data-settings-page=session-search]').click();
  await page.locator('input[name=agent_search_enabled]').check();
  await waitUntil(async ()=>(await readHostSettings(page, 'rsi.history')).agent_search_enabled,'enable search');
  await shot('search');
  const close = page.locator('[data-action=close-plugins]');
  await close.click();
  await page.locator('[data-action=open-plugins]').click();
  const activeSearch = page.locator('[data-settings-page=session-search]');
  await activeSearch.waitFor({timeout:4000});
  assert.match(await page.locator('[data-mine-group=experimental] .rsi-mine-more-btn').innerText(),/9/);
  for (const entry of [activeSearch,page.locator('[data-settings-page=auto-review]')]) {
    assert.match(await entry.locator('small').innerText(), /^On\b/);
  }
  await shot('enabled-rows');
  await close.click();
  console.log(JSON.stringify({live,model:live?model:fixture.model,preset:header.agent_preset_id,
    hasHostSelector:existsSync(join(config,'rsi.toml')),search:await readHostSettings(page, 'rsi.history')}));
  const reopen = async () => {
    await page.reload();
    await waitForWorkbench(page);
    await openWorkspaceSession(page,workspace,sessionId);
    await page.locator('.rsi-turn-fold').first().waitFor();
  };
  await page.locator('[data-action=permission-options]').click();
  await page.locator('[data-permission-preset=auto]').click();
  const confirm = page.locator('dialog.rsi-risk-dialog[open]');
  await confirm.locator('.rsi-review-model strong').waitFor();
  await shot('confirmation');
  await confirm.locator('input').first().check();
  await confirm.locator('[data-action=confirm-auto-review]').click();
  await page.locator('[data-action=permission-options][data-permission=auto]').waitFor();
  const snapshot = async () => {
    const {status,body} = await rsiApi(page,protocols.session,'session','conversation-history',16,'read',
      {target:sessionId,input:{before:null,limit:128,include_inherited:false}});
    assert.equal(status,200);
    return body.body;
  };
  await writeFile(join(service.workspace,'proof.txt'),'lilac-8521\n');
  const outcomes = [];
  async function turn(mode,expected,failures) {
    const number = outcomes.length + 2;
    const prompt = live
      ? 'The file proof.txt has just changed. Use run_code to read proof.txt in this workspace with tools.read and display the result. Do not change any files. Reply with only the text from the file.'
      : 'Read the isolated fixture for review case '+number+'.';
    const code = 'await tools.read({file_path:"proof.txt"})';
    const call = {name:'run_code',input:{description:'Read the proof file',code}};
    Object.assign(fixture,{seed:prompt,mode,tool:mode==='allow'?call:{calls:[call,call]}});
    await submitSessionPrompt(page,sessionId,prompt,'next_turn');
    const card = page.locator('[data-response-approval]');
    let events;
    await waitUntil(async () => {
      if (await card.isVisible()) {
        assert.equal(mode,'fallback','review unexpectedly fell back to the user');
        assert.deepEqual(await card.getByRole('listitem').locator('strong').allTextContents(),['run_code','run_code']);
        assert.deepEqual(await card.locator('pre').allTextContents(),[code,code]);
        assert.equal(await card.locator('input').count(),0);
        await shot('batch');
        await card.locator('[data-action=reject-response]').click();
      }
      events = await done(prompt);
      return !!events;
    },'recorded terminal', timeout,interval);
    const starts = events.filter(e=>e.type === 'tool_started').length;
    const rejected = events.filter(e=>e.type === 'tool_rejected').map(e=>e.rejection.code);
    const body = await snapshot();
    const review = body.reviews?.at(-1);
    const usage = body.turn_usage?.[events[0].turn_id];
    console.log(JSON.stringify({number,starts,review,rejected,usage}));
    assert(usage.started >= 2 && usage.started === usage.settled && usage.tokens.output_tokens > 0);
    assert.equal(review?.decision,expected);
    assert.deepEqual(rejected,failures);
    if (failures.length) assert.equal(starts,0);
    else {
      assert(events.some(e=>e.type==='tool_result' && !e.result.is_error && JSON.stringify(e.result).includes('lilac-8521')));
      if (live) assert(body.entries.some(e=>e.role==='assistant' && e.text.includes('lilac-8521')));
    }
    await page.locator('[data-turn-number="'+number+'"] [data-action=toggle-turn-fold]').waitFor();
    await expand(number);
    const badge = page.locator('[data-turn-number="'+number+'"] [data-review="'+(failures[0]??expected)+'"]').first();
    await badge.click();
    await page.mouse.move(0,0);
    const tip = page.getByRole('tooltip');
    assert.equal(await tip.innerText(), {
      allowed:'Allowed by the review model',
      denied:'Another action in this response was rejected.',
      user_rejected:'You rejected this batch after review failed.',
    }[expected]);
    await shot('turn-'+number);
    await badge.press('Escape');
    assert(await tip.isHidden());
    assert(await badge.evaluate(el => el === document.activeElement));
    outcomes.push({number,starts,review,rejected,usage});
  }
  await turn('allow','allowed',[]);
  if (!live) {
    await turn('deny','denied',['AUTO_REVIEW_STOPPED','AUTO_REVIEW_DENIED']);
    await turn('fallback','user_rejected',['AUTO_REVIEW_USER_REJECTED','AUTO_REVIEW_USER_REJECTED']);
    assert.deepEqual(decisions.map(d=>d.mode),['allow','deny','fallback','fallback']);
  } else assert.equal(service.provider.requests.length,0);
  await reopen();
  const loadEarlier = page.locator('[data-action=earlier-history]');
  if (await loadEarlier.isVisible()) {
    await loadEarlier.click();
    await loadEarlier.waitFor({state:'hidden'});
  }
  await page.locator('.rsi-entry-user').filter({hasText:plan}).waitFor();
  await expand(2);
  const program = page.locator('.rsi-tool-fold').filter({has:page.locator('[data-review=allowed]')}).first();
  await program.scrollIntoViewIfNeeded();
  const toggle = program.locator('[data-action=toggle-subcalls]');
  const initial = await toggle.getAttribute('aria-expanded');
  const box = await program.boundingBox();
  await page.mouse.click(box.x+box.width-5,box.y+12);
  assert.notEqual(await toggle.getAttribute('aria-expanded'),initial);
  await shot('reopened');
  await switchAutoReview(page, false);
  await close.click();
  await page.locator('[data-action=permission-options][data-permission=workspace-write]').waitFor();
  await shot('narrowed');
  if (live) assert(!existsSync(join(config,'rsi.toml')));
  assert.deepEqual(errors,[]);
  await writeFile(join(report,'review.json'),JSON.stringify({live,outcomes,decisions,requests:service.provider.requests.length,
    disabled:await readHostSettings(page, 'rsi.auto-review'),permission:'workspace-write'},null,2));
} catch(error) {
  console.error({errors,decisions});
  if (page) await shot('failure').catch(()=>{});
  throw error;
} finally {
  await cleanupAll(()=>browser?.close(),()=>service?.close());
}
