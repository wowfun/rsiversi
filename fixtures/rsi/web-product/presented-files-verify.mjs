import assert from 'node:assert/strict';
import { mkdir, unlink, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { cleanupAll } from './cleanup.mjs';
import { liveFixture } from './live-fixture.mjs';
import { closePaired, paired } from './paired-env.mjs';
import { startService, waitUntil } from './service.mjs';
import { recordTaskFailure } from './task-checks.mjs';
import { connectWithLocalLaunch, createWorkspaceSession, isSessionSettled, launchWorkbenchBrowser, writeBrowserResult, openWorkspaceSession,
  protocols, rsiApi, submitSessionPrompt } from './workbench-browser.mjs';

const report = process.env.RSI_WEB_REPORT;
assert(report, 'Provide a fresh RSI_WEB_REPORT directory');
const live = process.argv.includes('--live');
let service, browser, page, fixture;
try {
  if (live) {
    fixture = await liveFixture({localWeb:true,foregroundHost:true});
    service = fixture.service;
  } else {
    await mkdir(report);
    service = await startService({binary:paired.binary,assets:paired.assets,report,localWeb:true,foregroundHost:true});
  }
  const directory = join(service.workspace, 'Documents');
  await mkdir(directory);
  const notes = join(directory, '笔记 1.txt');
  const diagram = join(directory, 'chart.svg');
  await writeFile(notes, 'Original notes.');
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="green"/></svg>';
  await writeFile(diagram, svg);
  const paths = ['Documents/笔记 1.txt','Documents/chart.svg'].map(path => Buffer.from(path).toString('hex'));
  if (!live && process.platform !== 'win32') {
    const rawDirectory = Buffer.concat([Buffer.from(service.workspace + '/'),Buffer.from([255])]);
    await mkdir(rawDirectory);
    await writeFile(Buffer.concat([rawDirectory,Buffer.from('/plot.svg')]), svg);
    paths.push('ff2f706c6f742e737667');
  }
  browser = await launchWorkbenchBrowser();
  page = await browser.newPage({locale:'en-US',viewport:{width:1440,height:900}});
  page.setDefaultTimeout(20_000);
  await connectWithLocalLaunch(page, service.launchUrl);
  const {sessionId, workspace} = await createWorkspaceSession(page, service.workspace);
  const prompt = live
    ? 'Use the present tool once for the two existing files in this order: Documents/笔记 1.txt with description Handoff notes, then Documents/chart.svg with description Review diagram. Use the paths and descriptions exactly. Then confirm briefly.'
    : 'Present the handoff files.';
  await submitSessionPrompt(page, sessionId, prompt);
  const cards = page.getByRole('region', {name:'Presented files'});
  await waitUntil(() => isSessionSettled(page, sessionId), 'settled turn',live ? 180_000 : 30_000);
  const history = async () => {
    const {status,body} = await rsiApi(page, protocols.session, 'session','conversation-history',16,'read',
      {target:sessionId, input:{before:null,limit:32,include_inherited:false}});
    assert.equal(status,200);
    const tool = body.body.entries.find(entry => entry.tool_name === 'present' && entry.tool_result);
    assert.equal(tool?.tool_result.is_error, false);
    return tool.tool_result.value.presented;
  };
  const declared = await history();
  assert.deepEqual(declared.files.map(file => file.path_hex),paths);
  await service.restart(async () => { await writeFile(notes, 'Edited after shutdown.'); });
  await connectWithLocalLaunch(page, service.launchUrl);
  await openWorkspaceSession(page, workspace, sessionId);
  assert.deepEqual(await history(),declared);
  const processRow = page.locator('[data-action="toggle-turn-fold"]');
  const label = await processRow.getAttribute('aria-label');
  assert.match(label, /^Completed in [0-9hms]+ · \d+ steps?$/);
  assert.equal(await processRow.innerText(), label.split(' · ')[0]);
  await processRow.press('Enter');
  assert.equal(await processRow.getAttribute('aria-expanded'),'true');
  await processRow.press('Space');
  assert.equal(await processRow.getAttribute('aria-expanded'),'false');
  assert(await processRow.evaluate(el=>el===document.activeElement));
  await cards.getByRole('button', {name:/Handoff notes/}).focus();
  await page.screenshot({path:join(report,'reopened-deliveries.png')});
  await cards.getByRole('button', {name:/Handoff notes/}).press('Enter');
  const viewer = page.locator('.rsi-dock-host:not([hidden]) .rsi-file-viewer');
  const inline = viewer.locator('.rsi-inline-preview');
  await inline.getByText('Edited after shutdown.', {exact:true}).waitFor();
  await writeFile(notes, 'Updated while open.');
  await inline.getByText('Updated while open.', {exact:true}).waitFor();
  await cards.getByRole('button', {name:/Review diagram/}).click();
  const image = inline.locator('img');
  await image.waitFor();
  await waitUntil(() => image.evaluate(el => el.alt === 'chart.svg' && el.complete && el.naturalWidth === 8), 'current workspace SVG');
  await writeFile(diagram, `<svg xmlns="http://www.w3.org/2000/svg" width="432" height="180">
    <rect width="432" height="180" fill="white"/>
    <g fill="#183751" font-family="sans-serif">
      <text x="24" y="40" font-size="20" font-weight="bold">Review progress</text>
      <text x="24" y="90">Approved</text><text x="360" y="90">12</text>
      <text x="24" y="138">Pending</text><text x="360" y="138">4</text>
    </g>
    <rect x="122" y="72" width="216" height="24" fill="#137566"/>
    <rect x="122" y="120" width="72" height="24" fill="#44639a"/>
  </svg>`);
  await waitUntil(() => image.evaluate(el => el.alt === 'chart.svg' && el.complete && el.naturalWidth === 432),
    'updated workspace SVG while open');
  const workspaceImageWidth = await image.evaluate(el => el.naturalWidth);
  await page.screenshot({path:join(report,'workspace-image.png')});
  if (!live && process.platform !== 'win32') {
    const raw = cards.getByRole('button', {name:/plot.svg.*Byte-path diagram/});
    assert.equal(await raw.getAttribute('title'), 'path_hex:ff2f706c6f742e737667');
    assert.equal(await raw.locator('..').locator('[data-action="open-in-app"]').count(),0);
    await raw.click();
    await waitUntil(() => image.evaluate(el => el.alt === 'plot.svg' && el.complete && el.naturalWidth === 8),
      'image under byte-path directory');
  }
  await unlink(diagram);
  await cards.getByRole('button', {name:/Review diagram/}).click();
  const missing = viewer.getByRole('status').filter({hasText:'This file is missing from the workspace.'});
  await missing.waitFor();
  await missing.getByRole('button',{name:'Try again'}).waitFor();
  assert.equal(await page.locator('.rsi-file-preview:visible [data-action="open-in-app"]').count(),0);
  await page.screenshot({path:join(report,'missing-file.png')});
  assert.equal(await viewer.locator(':is(iframe, .rsi-inline-preview):visible').count(),0);
  assert.equal(await cards.locator('.rsi-delivery-card').count(),paths.length);
  if (live) assert.equal(service.provider.requests.length,0);
  await writeBrowserResult(join(report,'result.json'), browser, {ok:true,declared,
    ...(live && {model:fixture.model,mock_requests:service.provider.requests.length}),
    changedTextAfterRestart:true,externalEditWhileOpen:true,workspaceImageWidth,missingFileReported:true,sha256:await paired.sha256()});
} catch (error) {
  if (page) await recordTaskFailure(page, report, {error:String(error),errors:[]});
  throw error;
} finally {
  await cleanupAll(() => browser?.close(), () => fixture ? fixture.close() : service?.close(), closePaired);
}
