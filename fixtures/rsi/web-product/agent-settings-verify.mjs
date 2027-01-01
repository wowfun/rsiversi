// Exercise the product defaults without copying a Host Profile or configuring Node.
import assert from 'node:assert/strict';
import {existsSync} from 'node:fs';
import {mkdir, writeFile} from 'node:fs/promises';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {liveTurnTerminal} from './evidence.mjs';
import {cleanupAll} from './cleanup.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  connectWithLocalLaunch, createWorkspaceSession, launchBrowserOptions, openWorkspaceSession,
  protocols, readSessionHistory, rsiApi, submitSessionPrompt, waitForWorkbench,
} from './workbench-browser.mjs';

const [binary, assets, report] = process.argv.slice(2);
await mkdir(report, {recursive:true});
let service, browser, page;
const catalog = [];
const errors = [];
const script = {
  onToolCall([call]) {
    if (script.forced) Object.assign(call, script.forced);
  },
};
async function settings(namespace, fields) {
  const {status, body} = await rsiApi(page, protocols.settings, 'settings', 'read', 1, 'read', {namespace});
  assert.equal(status, 200);
  if (!fields) return body.value;
  const updated = await rsiApi(page, protocols.settings, 'settings', 'set_fields', 2, 'mutation', {
    namespace, expected:{scope_id:body.scope_id, revision:body.revision}, fields,
  });
  assert.equal(updated.status, 200, JSON.stringify(updated.body));
  return updated.body.value;
}

try {
  service = await startService({
    binary, assets, report, localWeb:true, scriptedTurn:script,
    async onRequest(body, turn) {
      const tools = (body.tools ?? []).map(t => t.function);
      const program = tools.find(tool => tool.name === 'run_code');
      const system = body.messages.filter(m => m.role === 'system').flatMap(m => m.content);
      const has = text => system.some(block => block.text?.includes(text));
      const guidance = system.find(block => block.text?.includes('For run_code,'))?.text;
      assert.equal(!!guidance, !!program);
      if (program) {
        assert.equal(guidance.includes('content[0].text'), !!program.parameters.$defs?.read);
        assert.match(program.description, /top-level return/i);
        assert.match(program.description, /final expression/i);
        assert.match(program.parameters.properties.code.description, /await tools\./);
      }
      const direct = name => tools.some(tool => tool.name === name);
      const history = direct('history_search') || !!program?.parameters?.$defs?.history_search;
      catalog.push({prompt:turn.prompt, history, program:!!program, read:direct('read'), write:direct('write'),
        depth:has('Delegation depth'), role:has('Check data assumptions'),
        emptyRoles:has('No definitions listed.'), activePlan:has('Plan mode is enabled.'),
        inactivePlan:has('Plan mode is disabled.'), reviewPlan:has('save it with plan_write')});
      if (!turn.completedTool && ['Enable search', 'Disable search'].includes(turn.prompt)) {
        await settings('rsi.history', {agent_search_enabled:turn.prompt === 'Enable search'});
      }
    },
  });
  browser = await chromium.launch(launchBrowserOptions());
  page = await browser.newPage({locale:'en-US', viewport:{width:1280,height:850}});
  page.setDefaultTimeout(12000);
  page.on('pageerror', e => errors.push(e.message));
  await connectWithLocalLaunch(page, service.launchUrl);
  await writeFile(join(service.workspace, 'proof.txt'), 'verified\n');
  assert.deepEqual(await settings('rsi.history'), {agent_search_enabled:false});
  assert.deepEqual(await settings('rsi.auto-review'), {enabled:false, safe_calls:true});
  assert.equal((await settings('rsi.subagent')).enabled, false);
  const {sessionId, workspace, header} = await createWorkspaceSession(page, service.workspace);
  assert.equal(header.agent_preset_id, 'ptc');
  const facts = async () => (await readSessionHistory(page, sessionId)).facts.map(e => e.body ?? e);
  const read = {name:'read', input:{file_path:'proof.txt'}};
  const approve = page.locator('[data-action=approve-tool]');
  async function turn(prompt, tool = read, forced = undefined) {
    Object.assign(script, {seed:prompt, tool, forced});
    const receipt = await submitSessionPrompt(page, sessionId, prompt, 'next_turn');
    let events, terminal;
    await waitUntil(async () => {
      if (await approve.first().isVisible()) await approve.first().click();
      const history = await facts();
      terminal = liveTurnTerminal(history, prompt, receipt.body.observed_fact_seq);
      if (terminal) events = history.filter(e => e.turn_id === terminal.turn_id);
      return !!terminal;
    }, prompt);
    const starts = events.filter(e => e.type === 'tool_started').length;
    console.log(JSON.stringify({prompt, outcome:terminal.outcome, starts}));
    assert.equal(terminal.outcome.status, forced ? 'failed' : 'completed');
    if (forced) {
      assert.equal(starts, 0);
      assert.equal(terminal.outcome.code, 'tool.not_admitted');
    } else {
      assert(events.some(e => e.type === 'tool_result' && !e.result.is_error));
    }
    return events;
  }
  for (const [prompt, expected] of [['Enable search',[false,true]],['Disable search',[true,false]]]) {
    await turn(prompt);
    const rows = catalog.filter(r => r.prompt === prompt);
    assert(rows.every(r => r.program && !r.read && !r.write));
    assert.deepEqual(rows.map(r => r.history), expected);
  }
  const model = {deployment:'fixture', model:'fixture-model'};
  assert(!catalog.some(row => row.emptyRoles), 'empty role catalog should not add prompt text');
  assert(!catalog.some(row => row.activePlan || row.inactivePlan), 'unmodified Plan policy should not add prompt text');
  const roles = join(service.workspace,'.agents','agents');
  await mkdir(roles,{recursive:true});
  await writeFile(join(roles,'review.md'),'---\ndescription: Check data assumptions\n---\nRead the evidence.');
  await settings('rsi.subagent',{max_depth:0});
  await turn('Depth disabled');
  const disabled = catalog.filter(r => r.prompt === 'Depth disabled');
  assert(disabled.length && disabled.every(r => r.depth && !r.role));
  await settings('rsi.subagent', {enabled:true, allow_parent_model:true, max_depth:1});
  const models = await turn('Authorized routes', {name:'list_subagent_models', input:{}});
  assert.deepEqual(models.find(e => e.type === 'tool_result').result.value.models, [model]);
  const child = await turn('Explicit model', {name:'subagent', input:{model,task_name:'sample',message:'Check the sample'}});
  assert(child.some(e => e.type === 'tool_result' && e.result.value.session_id));
  assert(catalog.some(r=>r.prompt==='Explicit model' && r.role && !r.depth));
  await waitUntil(()=>catalog.some(r=>r.prompt==='Check the sample'),'child provider request');
  assert(catalog.filter(r=>r.prompt==='Check the sample').every(r=>r.depth && !r.role));
  await settings('rsi.subagent', {enabled:false});
  await page.reload();
  await waitForWorkbench(page);
  await openWorkspaceSession(page, workspace, sessionId);
  const editor = page.locator('[data-composer-input]');
  await editor.fill('/plan');
  await page.getByRole('option', {name:/\/plan\b/}).click();
  await page.locator('[data-command-pill="plan"]').waitFor();
  await page.locator('[data-action=send-prompt]').click();
  await page.getByRole('button', {name:'Leave plan mode'}).waitFor();
  const plan = await turn('Read during plan');
  assert(plan.some(e => e.type === 'tool_result' && e.result.content[0].text.includes('L1: verified')));
  const planned = catalog.filter(r => r.prompt === 'Read during plan');
  assert(planned.length && planned.every(r => !r.program && r.read && !r.write && !r.role && !r.depth));
  assert(planned.every(r => r.activePlan && r.reviewPlan && !r.inactivePlan));
  await turn('Denied writer', read, {name:'write', input:{file_path:'forbidden',content:'no'}});
  await turn('Denied program', read, {name:'run_code', input:{description:'test',code:'await tools.write({file_path:"forbidden",content:"no"})'}});
  assert(!existsSync(join(service.workspace,'forbidden')));
  await page.screenshot({path:join(report,'plan.png')});
  assert.deepEqual(errors, []);
  console.log(JSON.stringify({catalog}));
} catch (error) {
  console.error({catalog,errors});
  await page?.screenshot({path:join(report,'failed.png')}).catch(() => {});
  throw error;
} finally {
  await cleanupAll(() => browser?.close(), () => service?.close());
}
