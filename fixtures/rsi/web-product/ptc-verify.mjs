import { paired } from './paired-env.mjs';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { fixtureUsage, startService, waitUntil } from './service.mjs';
import { configureProgram, nativePrograms } from './program-fixture.mjs';
import {
  openWorkspaceSession,
  connectWithLocalLaunch,
  createWorkspaceSession,
  launchBrowserOptions,
  readSessionHistory,
  revealTool,
  rsiApi, protocols,
  waitForWorkbench,
  submitSessionPrompt,
} from './workbench-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';
import { cleanupAll } from './cleanup.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report && process.env.RSI_TEST_NODE, 'new report and explicit RSI_TEST_NODE required');
await mkdir(report, { recursive: false });
const binary = process.env.RSI_WEB_BINARY ?? paired.binary;
const assets = process.env.RSI_WEB_ASSETS ?? paired.assets;
await writeFile(join(report, 'binary.json'), JSON.stringify({ sha256: await paired.sha256() }));

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!browserNames(process.env.RSI_WEB_BROWSER).includes(name)) continue;
  const folder = join(report, name);
  await mkdir(folder);
  let service, browser, page;
  const errors = [];
  try {
    service = await startService({
      binary,
      assets,
      report: folder,
      localWeb: true,
      foregroundHost: true,
      async configure(input) {
        await configureProgram(input);
        const file = join(input.config,"settings.json");
        const settings = JSON.parse(await readFile(file,"utf8"));
        settings["rsi.agent"].require_approval = true;
        await writeFile(file,JSON.stringify(settings));
      },
    });
    browser = await engine.launch(launchBrowserOptions());
    const context = await browser.newContext({ locale: 'en-US', viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    await connectWithLocalLaunch(page, service.launchUrl);
    await writeFile(join(service.workspace, 'ptc.txt'), 'first\nsecond');
    const { sessionId, workspace, header } = await createWorkspaceSession(page, service.workspace);
    assert.equal(header.agent_preset_id, 'ptc');
    const facts = async () => (await readSessionHistory(page, sessionId)).facts.map(fact => fact.body ?? fact);
    const card = page.locator('.rsi-interaction-card[data-approval-id]');
    const approval = card.locator('[data-action="approve-tool"]');
    const nested = card.filter({has:page.locator('[data-label="approval.path"] + dd', {hasText:/^"ptc\.txt"$/})});
    const allowRead = nested.locator('[data-action="approve-tool"]');
    async function start(prompt) {
      assert.deepEqual(await nativePrograms(service), [], 'no idle Node processes');
      await submitSessionPrompt(page, sessionId, prompt, 'next_turn');
    }
    async function settled(turn, status) {
      await waitUntil(async () => {
        const events = await facts();
        const terminal = events.filter(event => event.type === 'turn_terminal')[turn];
        if (!terminal) return false;
        assert.equal(terminal.outcome.status, status, JSON.stringify(terminal.outcome));
        return true;
      }, status + ' PTC turn', 90_000);
      assert.deepEqual(await nativePrograms(service), [], 'Node reaped before settlement');
    }
    async function verifyResult() {
      const events = await facts();
      const results = events.filter(event => event.type === 'tool_result');
      assert.equal(results.length, 2);
      assert(results.every(event => event.result.is_error === false), JSON.stringify(results));
      assert.equal(results[0].result.value.total_lines, 2);
      assert.deepEqual(results[1].result.value, {total:42});
      const read = async (operation, version, input) => {
        const reply = await rsiApi(page, protocols.session, 'session', operation, version, 'read',
          {target:sessionId,input});
        assert.equal(reply.status, 200);
        assert.equal(reply.body.target, sessionId);
        return reply.body.body;
      };
      const {model_requests:requests, earlier_turns:earlierTurns, entries} = await read('conversation-history',15,{before:null,limit:64,include_inherited:false});
      assert.equal(requests.length, 2);
      assert.equal(earlierTurns,0);
      const outline = await read('turn-outline',1,1);
      assert.equal(outline.number,1);
      assert.equal(outline.prompt,'PTC_FIXTURE_COMPLETE');
      assert.equal(outline.response,entries.findLast(entry => entry.role === 'assistant').text);
      const attempts = events.filter(event => event.type === 'model_attempt_settled');
      for (const [index,request] of requests.entries()) {
        const {effect_id,attempt:{records}} = attempts[index];
        assert.equal(request.effect_id, effect_id);
        assert(request.intent_seq < request.started_seq && request.started_seq < request.settled_seq);
        const first = records.find(record => record.k === (index ? 'text' : 'tool_args'));
        assert.equal(request.first_output_ms, first.t0);
        assert.equal(request.elapsed_ms, records.at(-1).t);
        assert.equal(request.tokens.output_tokens, fixtureUsage.completion_tokens);
      }
      const tools = async (offset, maximum_bytes) => (await read('evidence',1,{
        intent_seq:requests[1].intent_seq,section:'tools',offset,maximum_bytes,
      })).content;
      const first = await tools(0,1024);
      assert.equal(first.availability,'available');
      assert.equal(first.next_offset, Buffer.byteLength(first.text));
      const last = await tools(first.next_offset,262144);
      assert.equal(last.start,first.next_offset);
      assert.equal(last.next_offset,undefined);
      assert.equal(last.sha256,first.sha256);
      const source = first.text + last.text;
      assert.equal(Buffer.byteLength(source),first.total_bytes);
      const toolSha256 = createHash('sha256').update(source).digest('hex');
      assert.equal(toolSha256,first.sha256);
      assert.match(source, /"run_code"/);
      return {outline,attempts:requests.map(({first_output_ms,elapsed_ms}) => ({first_output_ms,elapsed_ms})),
        toolBytes:first.total_bytes,toolSha256};
    }

    await start('PTC_FIXTURE_COMPLETE');
    await page.reload();
    await waitForWorkbench(page);
    await openWorkspaceSession(page, workspace, sessionId);
    assert.equal(await card.locator('[data-label="approval.description"] + dd').textContent(), 'Count the input lines');
    assert.equal(await card.locator('pre').textContent(),
      "const data = await tools.read({path:'ptc.txt'}); const rows: number = data.value.total_lines; ({total: rows * 21})");
    await page.screenshot({path:join(folder,'program-approval.png')});
    await approval.click();
    await nested.waitFor();
    const id = await nested.getAttribute('data-approval-id');
    const answer = (owner, id) => rsiApi(page, protocols.session, 'session', 'answer-approval', 1, 'mutation',
      {target:sessionId,input:{owner,id,decision:'allow_once'}});
    const wrongOwner = await answer('foreign-session',id);
    assert(wrongOwner.status >= 400 && wrongOwner.status < 500, wrongOwner.rawText);
    const wrongId = await answer(sessionId,'foreign-approval');
    assert.equal(wrongId.status,200,wrongId.rawText);
    assert.equal(wrongId.body.body,false);
    assert.equal((await facts()).filter(event => event.type === 'tool_result').length,0);
    await page.screenshot({path:join(folder,'read-approval.png')});
    await allowRead.click();
    await settled(0, 'completed');
    const restored = await verifyResult();
    await service.restart();
    await connectWithLocalLaunch(page, service.launchUrl);
    await openWorkspaceSession(page, workspace, sessionId);
    assert.deepEqual(await verifyResult(), restored);
    const tool = await revealTool(page, 'run_code');
    assert.equal(await tool.locator(':scope > summary').innerText(), 'Source and result');
    const group = page.locator('.rsi-tool-fold');
    assert.equal(await group.locator('.rsi-process-summary').innerText(), 'Count the input lines');
    assert.equal(await group.locator('[data-action="inspect-tool"]').count(),1);
    assert.equal(await tool.locator('[data-action="inspect-tool"]').count(),0);
    await tool.locator(':scope > summary').click();
    const output = tool.locator(':scope > div .rsi-tool-output');
    assert.deepEqual(JSON.parse(await output.innerText()), {total:42});
    assert.match(await tool.locator('.rsi-program-source pre').innerText(), /const rows: number = data.value.total_lines/);
    for (const width of [1440, 390]) {
      await page.setViewportSize({width, height: 900});
      await output.scrollIntoViewIfNeeded();
      assert(await output.evaluate(node => [node, document.documentElement].every(el => el.scrollWidth <= el.clientWidth + 1)));
      await page.screenshot({path:join(folder,'result-' + width + '.png')});
    }
    await page.setViewportSize({width:1440, height:900});
    await tool.locator(':scope > summary').click();
    await start('PTC_FIXTURE_CANCEL');
    await approval.click();
    await allowRead.click();
    const completedReads = async () => (await facts()).filter(event =>
      event.type === 'tool_result' && event.result.value?.total_lines === 2).length;
    let pid;
    await waitUntil(async () => {
      const nodes = await nativePrograms(service);
      if (!nodes.length) return false;
      assert.equal(nodes.length, 1);
      pid = nodes[0].pid;
      return await completedReads() === 2;
    }, 'single foreground Node process after a successful subcall');
    await page.locator('[data-action="stop-turn"]').click();
    await settled(1, 'cancelled');
    assert.equal(await completedReads(), 2);
    const stopped = page.getByRole('button', {name:/Wait for cancellation.*Failed/});
    await stopped.waitFor();
    assert.equal(await stopped.getAttribute('aria-expanded'), 'false');
    await page.screenshot({path:join(folder,'cancelled.png')});
    await service.restart();
    await connectWithLocalLaunch(page, service.launchUrl);
    await openWorkspaceSession(page, workspace, sessionId);
    assert.equal(await completedReads(), 2, 'cancelled turn never reruns settled calls');
    assert.deepEqual(await nativePrograms(service), [], 'no Node process after reopen');
    assert.deepEqual(errors, []);
    results.push({scope:'ptc',browser:name,version:browser.version(),pid,restoredTotal:42, restored, wrongOwner:wrongOwner.status, wrongId:wrongId.body.body, completedReads:2, cancelled:true, ok:true});
  } catch (error) {
    await recordTaskFailure(page, folder, { error: String(error), errors });
    throw error;
  } finally {
    await cleanupAll(() => browser?.close(), () => service?.close());
  }
}

await writeFile(join(report, 'result.json'), JSON.stringify({ ok: true, family: paired.family, results }, null, 2));
