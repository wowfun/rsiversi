import assert from 'node:assert/strict';
import {mkdir, rename, writeFile} from 'node:fs/promises';
import {png} from './png.mjs';
import {join} from 'node:path';
import {chromium} from 'playwright';
import {closePaired, paired} from './paired-env.mjs';
import {startService, waitUntil} from './service.mjs';
import {
  connectWithDeviceReceipt, fixtureDefaultWorkspace, isSessionSettled,
  launchBrowserOptions, writeBrowserResult, protocols, rsiApi,
} from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Set RSI_WEB_REPORT to a fresh report directory');
await mkdir(report, {recursive:true});
let service, browser;
try {
  service = await startService({binary:paired.binary, assets:paired.assets, report, defaultWorkspace:true});
  browser = await chromium.launch(launchBrowserOptions());
  const page = await browser.newPage({locale:'en', ignoreHTTPSErrors:true, viewport:{width:1440,height:900}});
  page.setDefaultTimeout(10_000);
  const errors = [];
  let imports = 0, grammars = 0;
  page.on('pageerror', error => errors.push(error.message));
  page.on('request', request => {
    if (/\/chunks\/markdown-grammar-[\w-]+\.js$/.test(new URL(request.url()).pathname)) grammars++;
    if (/\/chunks\/katex-[\w-]+\.js$/.test(new URL(request.url()).pathname)) imports++;
  });
  let documentReads = 0;
  const imageReads = [];
  let ratingReads = 0;
  const presence = [];
  page.on("websocket", socket => socket.on("framesent", ({payload}) => {
    if (typeof payload === "string" && payload.includes("/files/read-lines/1/read")) documentReads++;
    if (typeof payload === "string" && payload.includes("/session/message-feedback/1/read")) ratingReads++;
    if (typeof payload === "string" && payload.includes("/files/workspace-image/1/read")) {
      const {input} = JSON.parse(payload.slice(payload.indexOf("\n") + 1));
      imageReads.push(Buffer.from(input,"hex").toString());
    }
    if (typeof payload === "string" && payload.includes("/files/presence/1/read")) {
      const request = JSON.parse(payload.slice(payload.indexOf("\n") + 1));
      presence.push(request.input.map(hex => Buffer.from(hex, "hex").toString()));
    }
  }));
  await connectWithDeviceReceipt(page, service.origin, service.register('Markdown fixture'));
  const ws = await fixtureDefaultWorkspace(page, service.home);
  await writeFile(join(ws.coordinates.path, 'sample.md'), '# Local preview\n\nThe link reached the workspace.');
  await mkdir(join(ws.coordinates.path, "guides"));
  await writeFile(join(ws.coordinates.path, "guides", "first draft.md"), "# Quoted file");
  const illustrated = join(ws.coordinates.path,"guides","diagram.md");
  await writeFile(illustrated,"# Local diagrams\n\n![First](plot.png)\n\n![Alias](./plot.png)");
  await writeFile(join(ws.coordinates.path,"guides","plot.png"),png(160,52,[32,120,145,255]));
  await writeFile(join(ws.coordinates.path,"guides","later.png"),png(240,62,[140,50,102,255]));
  const sourceText = Array.from({length:6000},(_,i) => "const row" + (i+1) + " = " + i + ";").join("\n");
  await writeFile(join(ws.coordinates.path,"example.ts"),sourceText);
  async function turn(prompt, marker) {
    await page.locator('[data-composer-input]').fill(prompt);
    await page.locator('[data-action=send-prompt]').click();
    const reply = page.locator('.rsi-entry-assistant').filter({hasText:marker}).last();
    await reply.waitFor();
    const session = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
    await waitUntil(() => isSessionSettled(page, session), 'settled reply');
    return reply;
  }
  const blankGrammarLoads = grammars;
  const ordinary = await turn([
    'Release notes &euro; &constructor;', 'See @example.ts#L4900, @example.ts#L12 and @guides/ with @"guides/first draft.md". @absent.ts @../outside', '', '这里**「完成」**了。 Read [the file](./sample.md).', '',
    'Jump to [line 4900](./example.ts#L4900), [line 12](./example.ts#L12) or [diagram source](./guides/diagram.md#L3).',
    '> The change is ready.', '', '- [x] ~~Old~~ *New*', '- [ ] Follow up',
    '', '```diff', '@@ -1 +1 @@', '-old', '+new', '```',
  ].join('\n'), 'Release notes');
  await ordinary.locator('strong').waitFor();
  assert((await ordinary.innerText()).includes('Release notes € &constructor;'), 'decode named references on first render');
  assert.equal(blankGrammarLoads, 0, 'blank workbench does not import Markdown');
  assert.equal(grammars, 1);
  const human = page.locator(".rsi-entry-user").filter({hasText:"Release notes"});
  const refs = human.locator('button[data-ref-chip=file]');
  await refs.nth(2).waitFor();
  assert.deepEqual(await refs.allTextContents(), ["example.ts#L4900", "example.ts#L12", "first draft.md"]);
  assert.equal(await human.locator("span[data-ref-chip=folder]").textContent(), "guides");
  assert(await refs.first().evaluate(chip => {
    const range = new Range();
    range.selectNodeContents(chip.lastChild);
    return Math.abs(range.getBoundingClientRect().top - chip.firstChild.getBoundingClientRect().top) <= 3;
  }), "file icon and label must share a line");
  assert((await human.innerText()).includes("@absent.ts @../outside"));
  assert.deepEqual(presence, [["example.ts","guides","guides/first draft.md","absent.ts"]]);
  await human.scrollIntoViewIfNeeded();
  await page.screenshot({path:join(report,"sent-mentions.png")});
  assert.equal(await ordinary.locator('strong').textContent(), '「完成」');
  assert.equal(await ordinary.locator('del').textContent(), 'Old');
  assert.deepEqual(await ordinary.locator('input[type=checkbox]').evaluateAll(items =>
    items.map(item => [item.checked, item.disabled])), [[true,true],[false,true]]);
  await ordinary.locator('pre code').scrollIntoViewIfNeeded();
  await page.waitForFunction(() => CSS.highlights.get('rsi-md-add')?.size && CSS.highlights.get('rsi-md-del')?.size);
  assert.equal(await page.evaluate(() => !!window.untrustedExecuted), false);
  assert.equal(imports, 0);
  const prompt = page.locator('button[data-notice="system_prompt"]').first();
  if (!await prompt.count()) await page.locator('.rsi-turn-fold-toggle[aria-expanded="false"]').first().click();
  if (!await prompt.count()) await page.locator('button[data-process-activity][aria-expanded="false"]').first().click();
  await prompt.click();
  const source = page.locator('[data-notice="system_prompt"] + .rsi-notice-source');
  await source.locator('pre').first().waitFor();
  assert((await source.innerText()).length > 30);
  assert.equal(await prompt.getAttribute("aria-expanded"), "true");
  await prompt.press("Enter");
  await source.waitFor({state:'detached'});
  assert.equal(await prompt.getAttribute("aria-expanded"), "false");
  const formulas = await turn('Two formulas\n\nThe identity $a^2+b^2=c^2$ and $$\\frac{1}{2}$$', 'Two formulas');
  await formulas.locator('math').nth(1).waitFor();
  assert.equal(await formulas.locator('mfrac').count(), 1);
  assert.equal(imports, 1);
  await page.screenshot({path:join(report, 'formulas.png')});
  assert.equal(ratingReads,0);
  await checkColdRetraction(page, formulas);
  assert.equal(ratingReads,1);
  const sessionFeedback = await checkSessionFeedback(page);
  const links = ordinary.locator('button.rsi-md-file');
  const reads = documentReads;
  await refs.first().press("Enter");
  const sourceFrame = page.locator('.rsi-file-viewer .rsi-inline-preview[title="example.ts"]');
  const late = sourceFrame.locator('[data-line="4900"].is-target');
  await late.waitFor();
  assert(await late.evaluate(el => el.getBoundingClientRect().top < window.innerHeight && el.getBoundingClientRect().top >= 0));
  const viewport = sourceFrame.locator(".preview-stage");
  assert.equal(await viewport.locator("pre").textContent(),sourceText);
  const rendered = await sourceFrame.locator(".code-line").count();
  assert(rendered < 1000, String(rendered));
  await viewport.press("Control+f");
  const find = sourceFrame.getByRole("searchbox");
  await find.fill("ROW5999 =");
  await sourceFrame.locator('[data-line="5999"]').waitFor();
  assert.equal(await find.evaluate(()=>String([...CSS.highlights.get("source-match")][0])), "row5999 =");
  await find.press("Escape");
  assert(await viewport.evaluate(el => el === document.activeElement));
  const shellChanges = await page.locator("#rsi-inspector-content").evaluateHandle(shell => {
    const changes = [];
    const observer = new MutationObserver(entries => {
      for (const entry of entries) changes.push(entry.attributeName);
    });
    observer.observe(shell, {attributes:true});
    return () => { observer.disconnect(); return changes; };
  });
  await links.filter({hasText:"line 12"}).click();
  await sourceFrame.locator('[data-line="12"].is-target').waitFor();
  await links.filter({hasText:"line 4900"}).click();
  await late.waitFor();
  assert.deepEqual(await shellChanges.evaluate(finish => finish()), []);
  await shellChanges.dispose();
  assert.equal(documentReads-reads,1);
  assert.equal(presence.length,1);
  await page.screenshot({path:join(report,"source-view.png")});
  await viewport.press("Control+f");
  await find.fill("row12 =");
  await sourceFrame.locator('[data-line="12"]').waitFor();
  await find.press("Escape");
  assert.equal(await late.count(), 0);
  await links.filter({hasText:"the file"}).click();
  await page.locator('.rsi-file-viewer .rsi-inline-preview[title="sample.md"]').getByText('The link reached the workspace.').waitFor();
  await page.screenshot({path:join(report, 'workspace-link.png')});
  const previousReads = documentReads;
  await refs.first().press("Enter");
  await late.waitFor();
  assert(await late.evaluate(el => {
    const box = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 2));
  }), "opening the same line in a retained preview must reveal the target again");
  assert.equal(documentReads, previousReads, "a retained preview must not fetch the same file again");
  await page.screenshot({path:join(report, 'workspace-link-return.png')});
  const wrap = sourceFrame.getByRole("button",{name:"Wrap",exact:false});
  await wrap.click();
  await viewport.press("Control+f");
  await find.fill("row3100 =");
  await sourceFrame.locator('[data-line="3100"]').waitFor();
  await find.press("Escape");
  const offset = () => viewport.evaluate(el=>el.scrollTop);
  const atRevision = await offset();
  assert(atRevision > 0);
  const update = join(ws.coordinates.path,"update.pending");
  await writeFile(update,sourceText+"\n// revision 2");
  await rename(update,join(ws.coordinates.path,"example.ts"));
  await page.waitForFunction(()=>document.querySelector('.rsi-inline-preview[title="example.ts"] pre')
    ?.textContent.endsWith("// revision 2"));
  const afterRevision = await offset();
  assert(Math.abs(atRevision-afterRevision) <= 1, JSON.stringify({atRevision,afterRevision}));
  assert.equal(await wrap.getAttribute("aria-pressed"),"true");
  assert.equal(await late.count(),0);
  await links.filter({hasText:"line 4900"}).click();
  await late.waitFor();
  await links.filter({hasText:"diagram source"}).click();
  const diagram = page.locator('.rsi-file-viewer .rsi-inline-preview[title="diagram.md"]');
  const render = diagram.getByRole("button",{name:"Rendered"});
  await diagram.locator('[data-line="3"].is-target').waitFor();
  assert.deepEqual(imageReads,[]);
  await render.click();
  const plots = diagram.locator("img");
  await plots.nth(1).waitFor();
  const firstPlot = await plots.first().getAttribute("src");
  assert.equal(await plots.nth(1).getAttribute("src"),firstPlot);
  assert.equal(await plots.first().evaluate(async el=>{await el.decode();return el.naturalWidth;}),160);
  await diagram.getByRole("button",{name:"Source"}).click();
  await render.click();
  assert.equal(await plots.first().getAttribute("src"),firstPlot);
  assert.deepEqual(imageReads,["guides/plot.png"]);
  await writeFile(illustrated+".pending","# Revised diagram\n\n![Second](later.png)");
  await rename(illustrated+".pending",illustrated);
  await diagram.getByText("Revised diagram").waitFor();
  assert.equal(await render.getAttribute("aria-pressed"),"true");
  const replacement = diagram.getByRole("img",{name:"Second"});
  assert.equal(await replacement.evaluate(async el=>{await el.decode();return el.naturalWidth;}),240);
  assert.notEqual(await replacement.getAttribute("src"),firstPlot);
  assert.deepEqual(imageReads,["guides/plot.png","guides/later.png"]);
  await page.screenshot({path:join(report,"illustrated-revision.png")});
  assert.deepEqual(errors, []);
  await writeBrowserResult(join(report, 'result.json'), browser,
    {status:'passed', presence, sessionFeedback, coldRetraction:true, ratingReads, blankGrammarLoads, grammars, ordinaryImports:0, formulaImports:imports, formulas:2, sourceLines:6000, rendered, sourceReads:1, retainedLineReveal:true, atRevision, afterRevision, imageReads, workspacePreview:true, systemPromptPreview:true});
} finally {
  await browser?.close();
  try { await service?.close(); } finally { await closePaired(); }
}

async function checkColdRetraction(page, answer) {
  const target = await page.locator(".rsi-session-item.is-active").getAttribute("data-session-id");
  const history = await rsiApi(page, protocols.session, "session", "conversation-history", 15, "read",
    {target,input:{before:null,limit:32,include_inherited:false}});
  const message_seq = history.body.body.entries.findLast(row => row.role === "assistant").fact_seq;
  const seeded = await rsiApi(page, protocols.session, "session", "change-message-feedback",1,"mutation",
    {target,input:{message_seq,if_version:null,value:{rating:"positive"}}});
  assert.equal(seeded.body.body.status, "saved");
  const helpful = answer.getByRole("button", {name:"Helpful",exact:true});
  assert.equal(await helpful.getAttribute("aria-pressed"), "false");
  await helpful.evaluate(button => button.click());
  await page.locator(".rsi-feedback-toast").waitFor();
  assert.equal(await page.locator("dialog.rsi-feedback").count(), 0);
  assert.equal(await helpful.getAttribute("aria-pressed"), "false");
  const removed = await rsiApi(page, protocols.session,"session","message-feedback",1,"read",{target,input:message_seq});
  assert.equal(removed.status, 200);
  assert.equal(removed.body.body, null);
}

async function checkSessionFeedback(page) {
  const target = await page.locator(".rsi-session-item.is-active").getAttribute("data-session-id");
  const human = page.locator(".rsi-entry-user");
  const messages = await human.count();
  const editor = page.locator("[data-composer-input]");
  const dialog = page.locator("dialog.rsi-feedback");
  await editor.fill("/feedback");
  await page.locator("[data-trigger-kind=command]").filter({hasText:"/feedback"}).click();
  await dialog.waitFor();
  assert.equal(await editor.evaluate(field => field.value),"");
  const buttons = dialog.locator('button[aria-pressed]');
  assert.equal(await buttons.count(),7);
  const chip = dialog.locator("button[value=service-stability]");
  await chip.click();
  await chip.click();
  assert.equal(await chip.getAttribute("aria-pressed"),"false");
  await chip.click();
  await dialog.getByRole("textbox").fill("  Reliable opening  ");
  await page.screenshot({path:join(report,"session-feedback.png")});
  await dialog.locator('button[type="submit"]').click();
  await page.locator(".rsi-feedback-toast").waitFor();
  await dialog.waitFor({state:"detached"});
  const response = await rsiApi(page,protocols.session,"session","plugin-record-segment",1,"read",{
    target,input:{producer:"rsi.feedback", first:0},
  });
  assert.equal(response.status,200);
  const {records} = response.body.body;
  assert.equal(records.length,1);
  assert.equal(records[0].kind,"feedback/record");
  assert(records[0].fact_anchor > 0);
  assert.deepEqual(records[0].payload,{category:"service-stability",text:"Reliable opening"});
  await editor.fill("Draft to keep");
  await page.locator("[data-action=conversation-actions]").click();
  await page.locator("[data-action=session-feedback]").click();
  await dialog.waitFor();
  await page.keyboard.press("Escape");
  await dialog.waitFor({state:"detached"});
  assert.equal(await editor.evaluate(field => field.value),"Draft to keep");
  await editor.fill("");
  assert.equal(await human.count(),messages);
  return {records:records.length,anchor:records[0].fact_anchor,category:records[0].payload.category,messages};
}
