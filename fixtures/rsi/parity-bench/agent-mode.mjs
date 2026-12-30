// Run separately on each product with its default Agent Mode and a fresh home.
import assert from 'node:assert/strict';
import {existsSync} from 'node:fs';
import {mkdir, readFile, writeFile} from 'node:fs/promises';
import {createRequire} from 'node:module';
import {join} from 'node:path';
import {reviewedToolReply, startService, waitUntil} from '../web-product/service.mjs';
import {launchBrowserOptions, fixtureDefaultWorkspace, waitForWorkbench} from '../web-product/workbench-browser.mjs';
import {messagesProvider} from './messages-provider.mjs';
import {navigateShell, sendReferenceSeed} from './idle-workbench.mjs';
import {configureReferenceWorkspace, launchShell} from './shell-process.mjs';
import {cleanupAll} from '../web-product/cleanup.mjs';

const {chromium} = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const [product, home, reference, binary, assets, report] = process.argv.slice(2);
assert(['reference', 'native'].includes(product));
const native = product === 'native';
const metrics = {};
let workspace, service, provider, shell, browser, page, started;
const script = {
  onToolCall(calls) {
    assert.equal(calls.length, 1);
    assert(calls[0].name === 'run_code' && calls[0].marker, 'Agent Mode must expose an SDK binding');
    started = performance.now();
  },
  onToolResult() {
    assert(started);
    metrics[script.seed] = performance.now() - started;
    started = undefined;
  },
};

await mkdir(home, {recursive:true});
await mkdir(report, {recursive:true});
try {
  if (native) {
    service = await startService({binary, assets, report, localWeb:true, defaultWorkspace:true, scriptedTurn:script});
    workspace = service.workspace;
    provider = service.provider;
  } else {
    workspace = await configureReferenceWorkspace(home, {disableTitleLlm:true});
    provider = await messagesProvider(undefined, script);
    shell = launchShell({product, home, reference,
      environment:{DEEPSEEK_API_KEY:'isolated-fixture-secret', DEEPSEEK_BASE_URL:provider.origin}});
  }
  browser = await chromium.launch(launchBrowserOptions());
  page = await browser.newPage();
  await navigateShell(page, native ? service.launchUrl : await shell.ticket);
  const editor = page.locator(native ? '[data-composer-input]' : '[data-composer-input][contenteditable=true]');
  const send = native ? page.locator('[data-action=send-prompt]') : page.getByRole('button',{name:'Send message', exact:true});
  const stop = native ? page.locator('[data-action=stop-turn]') : page.getByRole('button',{name:'Stop generating', exact:true});
  if (native) {
    await waitForWorkbench(page);
    await fixtureDefaultWorkspace(page, service.home);
  } else {
    const consent = page.getByRole('button', {name:'Continue',exact:true});
    const intro = page.getByRole('heading', {name:'Get started'});
    await consent.or(intro).or(editor).first().waitFor();
    if (await consent.isVisible()) await consent.click();
    await intro.or(editor).first().waitFor();
    if (await intro.isVisible()) await page.getByRole('button', {name:'Close',exact:true}).click();
    await page.locator('[data-row-key^="session:"][aria-selected="true"]').getByText('New Session',{exact:true}).waitFor();
  }
  const allowed = native ? page.locator('[data-action=approve-tool]') : page.getByRole('button', {name:/^(Allow once|Allow)$/});
  const answers = page.getByText(reviewedToolReply, {exact:true});
  const approvals = [];
  async function turn(seed, name, input) {
    script.seed = seed;
    script.tool = {name, input};
    const previous = await answers.count();
    if (native) {
      await editor.fill(seed);
      await send.click();
    } else await sendReferenceSeed(editor, send, seed);
    await waitUntil(async () => {
      if (await allowed.first().isVisible()) {
        approvals.push(seed);
        await allowed.first().click();
      }
      return (await answers.count()) === previous + 1;
    }, seed);
    await stop.waitFor({state:'hidden'});
    assert(metrics[seed] > 0);
  }
  const source = 'parity data\n';
  await writeFile(join(workspace,'prepared.txt'), source, {flag:'wx'});
  await turn('cold_read_ms','read',{file_path:'prepared.txt'});
  await turn('warm_write_ms','write',{file_path:'written.txt',content:source});
  assert.equal(await readFile(join(workspace,'written.txt'),'utf8'), source);
  await turn('warm_read_ms','read',{file_path:'written.txt'});
  await turn('promotion_ms','bash',{
    description:'Wait for release after coordinator settlement',
    command:'printf ready > started; for i in {1..600}; do if test -f release; then printf done > finished; exit; fi; sleep 0.1; done; exit 1',
    ...(native ? {foreground_wait_ms:100} : {timeoutMs:100}),
  });
  await waitUntil(() => existsSync(join(workspace,'started')), 'background start');
  assert(!existsSync(join(workspace,'finished')));
  await writeFile(join(workspace,'release'), '', {flag:'wx'});
  await waitUntil(() => existsSync(join(workspace,'finished')), 'job survived its coordinator');
  assert.equal(await readFile(join(workspace,'finished'),'utf8'), 'done');
  console.log(JSON.stringify({product, metrics, approvals, survived:true}));
} catch (error) {
  console.error('Agent Mode stage', script.seed, 'request count', provider?.requests.length);
  await page?.screenshot({path:join(report, product + '-agent-mode-failed.png')}).catch(() => {});
  throw error;
} finally {
  await cleanupAll(() => browser?.close(), () => service?.close(), () => shell?.close(), () => !native && provider?.close());
}
