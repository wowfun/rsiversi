import { paired } from '../web-product/paired-env.mjs';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { mkdir, readFile, appendFile, writeFile } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { startService, waitUntil } from '../web-product/service.mjs';
import { connectWithDeviceReceipt, disconnectBrowser, protocols, rsiApi, typertRpc } from '../web-product/dsh-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const binary = paired.binary, assets = paired.assets;
assert(assets);
const output = resolve(process.argv[2]);
await mkdir(output, { recursive: true });

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  const destination = join(output, name);
  await mkdir(destination, { recursive: true });
  const providerEvidence = [];
  const service = await startService({
    binary,
    assets,
    report: destination,
    onRequest(body) {
      providerEvidence.push({ tools: body.tools?.map(t => t.function?.name), results: body.messages?.filter(m => m.role === 'tool') });
    },
    async configure({ config, workspace }) {
      const quote = JSON.stringify;
      await appendFile(
        join(config, 'host-profiles/fixture/host.profile.toml'),
        `\n[[steps]]\nkind='patch'\ntarget='rsi-acp'\n[steps.config]\ndirectory=${quote(join(config, '../../state/rsiversi/acp'))}\n[[steps.config.endpoints]]\nid='sdk-agent'\nenabled=true\ncwd=${quote(workspace)}\nsandbox='danger-full-access'\n[steps.config.endpoints.launch]\nprogram=${quote(process.execPath)}\narguments=[${quote(resolve('fixtures/rsi/acp/agent.mjs'))},${quote(workspace)}]\n[steps.config.endpoints.launch.environment]\nFIXTURE_SECRET={kind='literal',value='private-fixture-secret'}\n[[steps.config.endpoints.mcp_servers]]\nname='fixture-mcp'\n[steps.config.endpoints.mcp_servers.launch]\nprogram='/usr/bin/python3'\n[steps.config.endpoints.mcp_servers.launch.environment]\nMCP_SECRET={kind='literal',value='private-fixture-secret'}\n`,
      );
    },
  });

  const browser = await engine.launch({ headless: true });
  const errors = [];
  let page;
  try {
    const context = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 980 } });
    page = await context.newPage();
    page.setDefaultTimeout(45_000);
    page.on('pageerror', error => errors.push(error.message));

    await connectWithDeviceReceipt(page, service.origin, service.register(`${name} ACP UI`));

    const created = await typertRpc(page, 'session/create', { cwd: service.workspace });
    assert.equal(created.result?.ok, true, JSON.stringify(created));
    const sessionId = created.result.value.sessionId ?? created.result.value.id;

    await typertRpc(page, 'chat/prompt', { sessionId, prompt: 'Please start an external delegation', attachments: [] });
    await waitUntil(async () => {
      const state = await typertRpc(page, 'session/state', { sessionId });
      return state.result?.ok && state.result.value?.running === false && service.provider.requests.length >= 2;
    }, 'external delegation turn settled', 45_000);

    const endpoints = await rsiApi(page, protocols.acp, 'acp', 'endpoints', 1, 'read', {});
    assert.equal(endpoints.status, 200, JSON.stringify(endpoints));

    await page.screenshot({ path: join(destination, 'delegation.png') });
    await page.setViewportSize({ width: 430, height: 900 });
    await page.screenshot({ path: join(destination, 'narrow.png') });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth > innerWidth + 1), false);

    // Close external peers via service stop or ACP close so child processes reap cleanly.
    const listed = await rsiApi(page, protocols.acp, 'acp', 'sessions', 1, 'read', { after: null });
    if (listed.status === 200 && Array.isArray(listed.body?.sessions)) {
      for (const ext of listed.body.sessions) {
        const extId = ext.session_id ?? ext.id;
        if (extId) await rsiApi(page, protocols.acp, 'acp', 'close', 1, 'mutation', { session_id: extId });
      }
    }

    const pidsText = await readFile(join(service.workspace, 'peer-pids'), 'utf8').catch(() => '');
    const pids = pidsText.trim() ? pidsText.trim().split('\n') : [];
    if (pids.length) {
      await waitUntil(async () => {
        for (const pid of pids) {
          try { process.kill(Number(pid), 0); return false; }
          catch (error) { if (error.code !== 'ESRCH') throw error; }
        }
        return true;
      }, 'external process reaping');
    }

    await disconnectBrowser(page);
    assert.deepEqual(errors, []);
    results.push({
      engine: name,
      version: browser.version(),
      mock_provider_requests: service.provider.requests.length,
      delegation_card: true,
      peers_reaped: pids.length,
      ok: true,
    });
  } catch (error) {
    if (page) await page.screenshot({ path: join(destination, 'failure.png') }).catch(() => {});
    results.push({ engine: name, ok: false, error: String(error), page_errors: errors });
    throw error;
  } finally {
    await writeFile(join(destination, 'provider-evidence.json'), JSON.stringify(providerEvidence, null, 2) + '\n');
    await browser.close();
    await service.close();
    await writeFile(join(output, 'result.json'), JSON.stringify(results, null, 2) + '\n');
  }
}
console.log(JSON.stringify(results));
