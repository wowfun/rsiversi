import { browserNames } from '../web-product/task-checks.mjs';
import { exerciseDelegation } from './external-conversation.mjs';
import { closePaired, paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, readFile, appendFile, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, waitUntil } from '../web-product/service.mjs';
import {
  connectWithDeviceReceipt,
  disconnectBrowser,
  inspectToolData,
  openBrowserPage,
  protocols,
  readCallerIdentity,
  registerWorkspace,
  revealTool,
  selectBlankWorkspace,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const binary = paired.binary, assets = paired.assets;
assert(assets);
const output = resolve(process.argv[2] ?? process.env.RSI_WEB_REPORT);
await mkdir(output, { recursive: true });

const results = [];
async function exercise(name, engine) {
  const destination = join(output, name);
  await mkdir(destination, { recursive: true });
  const service = await startService({
    binary,
    assets,
    report: destination,
    async configure({ config, workspace }) {
      const quote = JSON.stringify;
      const systemRoot = process.platform === 'win32'
        ? 'SystemRoot={kind="literal",value=' + quote(process.env.SystemRoot) + '}\n'
        : '';
      await appendFile(
        join(config, 'host-profiles/fixture/host.profile.toml'),
        `
[[steps]]
kind='patch'
target='rsi-acp'
[steps.config]
directory=${quote(join(config, '../../state/rsiversi/acp'))}
[[steps.config.endpoints]]
id='sdk-agent'
enabled=true
cwd=${quote(workspace)}
sandbox='danger-full-access'
[steps.config.endpoints.launch]
program=${quote(process.execPath)}
arguments=[${quote(resolve('fixtures/rsi/acp/agent.mjs'))},${quote(workspace)}]
[steps.config.endpoints.launch.environment]
${systemRoot}FIXTURE_SECRET={kind='literal',value='private-fixture-secret'}
[[steps.config.endpoints.mcp_servers]]
name='fixture-mcp'
[steps.config.endpoints.mcp_servers.launch]
program=${quote(process.execPath)}
[steps.config.endpoints.mcp_servers.launch.environment]
MCP_SECRET={kind='literal',value='private-fixture-secret'}
`,
      );
    },
  });

  const errors = [];
  let browser, page;
  try {
    ({ browser, page } = await openBrowserPage(engine, errors, {
      locale: 'en', ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 },
    }));
    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} ACP UI`));

    const workspace = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await selectBlankWorkspace(page, workspace.id);
    await page.locator('button[data-action=new-session]').click();
    await page.locator('[data-action=conversation-actions]').waitFor();
    const prompt = page.locator('[data-composer-input]');
    await prompt.fill('Please start an external delegation');
    await page.locator('[data-action=send-prompt]').click();
    await page.locator('.rsi-entry-assistant .rsi-entry-body').first().waitFor();
    await page.locator('[data-action=stop-turn]').waitFor({ state: 'hidden' });
    assert.equal(service.provider.requests.length, 2);
    const receipt = await revealTool(page, 'external_agent');
    await receipt.locator(':scope > summary').click();
    const identity = await receipt.locator('.rsi-tool-output pre').innerText();
    await page.screenshot({ path: join(destination, 'delegation.png') });
    await page.setViewportSize({ width: 430, height: 900 });
    await page.screenshot({ path: join(destination, 'narrow.png') });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth + 1), false);

    const { host_epoch } = await readCallerIdentity(page);
    const checks = await page.evaluate(exerciseDelegation, { protocol: protocols.acp, epoch: host_epoch });
    const lines = async file => (await readFile(join(service.workspace, file), 'utf8')).trim().split('\n');
    const created = await lines('new-count');
    assert.deepEqual(created, ['new']);
    const pids = await lines('peer-pids');
    assert.equal(pids.length, 3);
    await waitUntil(() => pids.every(pid => {
      try { process.kill(Number(pid), 0); return false; }
      catch (error) { if (error.code !== 'ESRCH') throw error; return true; }
    }), 'external process reaping');

    const data = await inspectToolData(page, receipt);
    for (const [field,value] of [['id',identity], ['endpoint','sdk-agent']]) {
      await data.getByText(JSON.stringify(field) + ': ' + JSON.stringify(value), {exact:true}).waitFor();
    }
    const capabilities = data.getByText('"capabilities": {…}', {exact:true});
    await capabilities.waitFor();
    await data.getByText(/^"generation": "[1-9]\d*"$/).waitFor();
    await page.locator('[data-trajectory=wrap]').click();
    await capabilities.evaluate(row => row.scrollIntoView({block:'center'}));
    await capabilities.click({trial:true});
    assert(await data.evaluate(row => [row, row.closest('.rsi-record-detail'), document.documentElement]
      .every(element => element.scrollWidth <= element.clientWidth + 1)));
    await page.screenshot({ path: join(destination, 'snapshot.png') });
    assert.equal(service.provider.requests.length, 2);
    await disconnectBrowser(page);
    assert.deepEqual(errors, []);
    results.push({
      engine: name,
      version: browser.version(),
      mock_provider_requests: service.provider.requests.length,
      ...checks,
      new_sessions: created.length,
      peers_reaped: pids.length,
      ok: true,
    });
  } catch (error) {
    results.push({ engine: name, ok: false, page_errors: errors.length, mock_provider_requests: service.provider.requests.length });
    throw error;
  } finally {
    await browser?.close();
    await service.close();
    await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2) + '\n');
  }
}
try {
  for (const name of browserNames(process.env.RSI_WEB_BROWSER)) await exercise(name, { chromium, firefox }[name]);
  console.log(JSON.stringify(results));
} finally {
  await closePaired();
}
