import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import { createReadStream } from 'node:fs';
import { mkdir, readFile, writeFile, copyFile, chmod } from 'node:fs/promises';
import { resolve, join } from 'node:path';
import { startService, boundedRun, waitUntil } from '../web-product/service.mjs';
import {
  connectWithDeviceReceipt,
  inspectToolValue,
  openWorkspaceSession,
  registerWorkspace,
  revealTool,
  selectBlankWorkspace,
  isSessionSettled,
  protocols,
  rsiApi,
  waitForWorkbench,
} from '../web-product/workbench-browser.mjs';

const require = createRequire(new URL('../web-product/package.json', import.meta.url));
const { chromium, firefox } = require('playwright');
const report = resolve(process.env.RSI_WORKBENCH_REPORT ?? '.local/notes/0908/evidence/p8-workbench-browser');
const original = process.env.RSI_WORKBENCH_BINARY;
const assets = process.env.RSI_WEB_ASSETS;
assert.ok(original && assets, 'RSI_WORKBENCH_BINARY and RSI_WEB_ASSETS are required');
await mkdir(report, { recursive: true });
await writeFile(
  join(report, 'fixture-scripts.json'),
  JSON.stringify(
    await Promise.all(
      ['./verify.mjs', '../web-product/service.mjs', '../web-product/workbench-browser.mjs'].map(async path => ({
        path,
        sha256: createHash('sha256').update(await readFile(new URL(path, import.meta.url))).digest('hex'),
      })),
    ),
    null,
    2,
  ),
);
const binary = join(report, process.platform === 'win32' ? 'workbench-addon.exe' : 'workbench-addon');
await copyFile(original, binary);
await chmod(binary, 0o700);
const binaryHash = createHash('sha256');
for await (const bytes of createReadStream(binary)) binaryHash.update(bytes);
const binarySha256 = binaryHash.digest('hex');
const profile = boundedRun(binary, ['fixture-profile']).stdout.toString();

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  const destination = join(report, name);
  await mkdir(destination, { recursive: true });
  const requests = [];
  const service = await startService({
    binary,
    assets,
    report: destination,
    embedded: true,
    registrationLabel: `${name} addon acceptance`,
    async configure({ config }) {
      const preset = join(config, 'agent-presets/workbench');
      await mkdir(preset, { recursive: true });
      await writeFile(join(preset, 'agent.profile.toml'), profile);
      const settingsPath = join(config, 'settings.json');
      const settings = JSON.parse(await readFile(settingsPath, 'utf8'));
      settings['rsi.agent-presets'] = { default: 'workbench' };
      await writeFile(settingsPath, JSON.stringify(settings));
    },
    onRequest({tools}, {prompt, completedTool}) {
      const functions = tools.map(tool => tool.function);
      requests.push({
        prompt, completedTool,
        tools: functions.map(fn => fn.name),
        description: functions.find(fn => fn.name === 'fixture_echo')?.description,
      });
    },
  });

  const browser = await engine.launch({ headless: true });
  const errors = [];
  let page;
  try {
    const context = await browser.newContext({ locale: 'en', ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    await connectWithDeviceReceipt(page, service.origin, service.registration);

    const workspace = await registerWorkspace(page, service.workspace);
    await page.reload();
    await waitForWorkbench(page);
    await selectBlankWorkspace(page, workspace.id);
    await page.locator('button[data-action=new-session]').click();
    const editor = page.locator('[data-composer-input]');
    await page.locator('[data-action=composer-actions]').click();
    await page.getByRole('option', {name:/\/feedback\b/}).waitFor();
    assert.deepEqual(await page.getByRole('option', {name:/\/(plan|goal|compact)\b/}).allTextContents(), []);
    await editor.press('Escape');
    await editor.fill('Please record a typed addon result');
    await editor.press('Enter');
    const sessionId = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
    await waitUntil(() => requests.some(r => r.completedTool), 'provider received the addon result');
    assert.equal(requests[0].description, 'Independent workbench A');
    await waitUntil(() => isSessionSettled(page, sessionId), 'typed addon turn settled');

    await page.reload();
    await waitForWorkbench(page);
    await openWorkspaceSession(page, workspace, sessionId);
    const tool = await revealTool(page, 'fixture_echo', 1);
    const data = await inspectToolValue(page, tool);
    await data.getByText('"label": "A"', {exact:true}).waitFor();
    await data.getByText('"arguments": {…}', {exact:true}).click();
    const message = data.getByText('"message": "中文 · typed result <script>literal</script>"', {exact:true});
    await message.waitFor();
    await page.locator('[data-trajectory=wrap]').click();
    for (const [width, label] of [[1440, 'typed-result'], [430, 'typed-result-narrow']]) {
      await page.setViewportSize({ width, height:900 });
      await message.evaluate(row => row.scrollIntoView({block:'center'}));
      await message.click({trial:true});
      assert(await message.evaluate(row =>
        [row, row.closest('.rsi-record-detail'), document.documentElement]
          .every(element => element.scrollWidth <= element.clientWidth + 1)), label);
      await page.screenshot({ path: join(destination, label + '.png') });
    }

    const namespace = 'fixture.workbench';
    async function readSettings() {
      const {status, body} = await rsiApi(page, protocols.settings, 'settings', 'read', 1, 'read', {namespace});
      assert.equal(status, 200);
      return body;
    }
    const snapshot = await readSettings();
    assert.equal(snapshot.value.note, 'fixture');
    const {scope_id, revision} = snapshot;
    const denied = await rsiApi(page, protocols.settings, 'settings', 'replace', 1, 'mutation', {
      namespace, expected:{scope_id, revision}, value:{note:'public browser settings'},
    });
    assert.equal(denied.status, 401);
    assert.deepEqual(await readSettings(), snapshot);

    assert.deepEqual(errors, []);
    results.push({ browser: name, version: browser.version(), requests, settingsWrite:denied.status, passed:true });
  } catch (error) {
    if (page) {
      await page.screenshot({ path: join(destination, 'failure.png'), fullPage: true }).catch(() => {});
      await writeFile(join(destination, 'failure.html'), await page.content()).catch(() => {});
    }
    await writeFile(join(destination, 'failure.json'), JSON.stringify({ error: String(error), errors, requests }, null, 2));
    throw error;
  } finally {
    await browser.close();
    await service.close();
  }
}

await writeFile(join(report, 'result.json'), JSON.stringify({ binarySha256, results }, null, 2));
console.log(JSON.stringify({ binarySha256, results }));
