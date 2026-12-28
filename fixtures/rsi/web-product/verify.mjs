import assert from 'node:assert/strict';
import { mkdir, mkdtemp, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { chromium, firefox } from 'playwright';
import { closePaired, paired } from './paired-env.mjs';
import { verifyPairing } from './pairing.mjs';
import { verifyLocalLaunch } from './local-launch.mjs';
import { verifyConversationDrafts } from './conversation-drafts.mjs';
import { startService, waitUntil } from './service.mjs';
import { openSidebarSettings,
  emulateTheme,
  openComposerFileChooser,
  connectWithDeviceReceipt,
  verifySignOut,
  launchBrowserOptions,
  registerWorkspace,
  revealTool,
  selectBlankWorkspace,
  waitForWorkbench,
} from './workbench-browser.mjs';
import { browserNames, recordTaskFailure } from './task-checks.mjs';

const args = process.argv.slice(2);
assert(args.length === 0 || (args.length === 1 && args[0] === '--primary-only'), 'Usage: node verify.mjs [--primary-only]');
const report = process.env.RSI_WEB_REPORT ?? await mkdtemp(join(tmpdir(), 'rsi-web-report-'));
await mkdir(report, { recursive: true });
const assets = process.env.RSI_WEB_ASSETS ?? paired.assets;
const binary = process.env.RSI_WEB_BINARY ?? paired.binary;
assert(binary && assets, 'Supply RSI_WEB_BINARY and RSI_WEB_ASSETS from one paired publication');
const selectedBrowsers = browserNames(process.env.RSI_WEB_BROWSER);
await writeFile(join(report, 'binary.json'), JSON.stringify({ source: binary, sha256: await paired.sha256() }));

await writeFile(join(report, 'pairing.json'), JSON.stringify(await verifyPairing(binary, assets), null, 2));
await writeFile(
  join(report, 'local-launch.json'),
  JSON.stringify(
    await verifyLocalLaunch(
      binary,
      assets,
      [['chromium', chromium], ['firefox', firefox]].filter(([name]) => selectedBrowsers.includes(name)),
    ),
    null,
    2,
  ),
);

const results = [];
for (const [name, engine] of [['chromium', chromium], ['firefox', firefox]]) {
  if (!selectedBrowsers.includes(name)) continue;
  const serviceReport = join(report, name);
  await mkdir(serviceReport, { recursive: true });
  let modelReply;
  const service = await startService({
    binary, assets, report:serviceReport,
    onRequest({messages}, turn) {
      if (turn.completedTool) modelReply = messages.findLast(message => message.role === 'tool')?.content;
    },
  });
  const browser = await engine.launch(launchBrowserOptions());
  const errors = [];
  const exchanges = [];
  let context, page;
  try {
    context = await browser.newContext({ ignoreHTTPSErrors: true, locale: 'en', viewport: { width: 1440, height: 900 } });
    context.on('response', async response => {
      if (!response.url().includes('/api/')) return;
      const headers = await response.allHeaders();
      exchanges.push({ path: new URL(response.url()).pathname, status: response.status(), protocol: headers['x-rsi-http-version'] ?? null });
    });
    page = await context.newPage();
    page.setDefaultTimeout(30_000);
    page.on('pageerror', error => errors.push(error.message));

    const receipt = service.register(`${name} product browser`);
    const localBootstrapRequests = [];
    const recordBootstrap = request => {
      if (new URL(request.url()).pathname === '/api/v2/browser-bootstrap') localBootstrapRequests.push(request.method());
    };
    page.on('request', recordBootstrap);
    await connectWithDeviceReceipt(page, service.origin, receipt);
    assert.equal((await context.cookies())[0]?.httpOnly, true);
    await page.goto(service.origin);
    await waitForWorkbench(page);
    page.off('request', recordBootstrap);
    assert.deepEqual(localBootstrapRequests, [], 'HTTPS browsers must skip the local ticket endpoint');

    // A Host registration must reach the already mounted browser.
    const ws = await registerWorkspace(page, service.workspace);
    await page.locator(`[data-action="toggle-workspace"][data-workspace-id="${ws.id}"]`).waitFor();
    await selectBlankWorkspace(page, ws.id);

    const wide = page.viewportSize();
    const resize = async layout => {
      const narrow = layout === 'narrow';
      await page.setViewportSize(narrow ? {width:390, height:844} : wide);
      await page.locator('.rsi-pane-left.is-drawer').waitFor({state:narrow ? 'attached' : 'detached'});
    };
    await resize('narrow');
    await emulateTheme(page, 'dark');
    await page.locator('button[data-action="toggle-navigation"][aria-expanded=false]:visible').click();
    await page.locator('.rsi-pane-left:not([inert])').waitFor({ state: 'visible' });
    const narrowOverflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert(narrowOverflow <= 1, `${name} narrow-dark horizontal overflow: ${narrowOverflow}`);
    await page.screenshot({ path: join(serviceReport, 'narrow-dark.png') });
    await page.locator('.rsi-pane-left button[data-action="toggle-navigation"]').click();
    await page.locator('.rsi-pane-left[inert]').waitFor({ state:'attached' });

    await resize('wide');
    await emulateTheme(page, 'light');
    const wideOverflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
    assert(wideOverflow <= 1, `${name} wide-light horizontal overflow: ${wideOverflow}`);
    await page.screenshot({ path: join(serviceReport, 'wide-light.png') });

    // Escape returns focus to the Settings launcher.
    await openSidebarSettings(page);
    await page.getByRole('dialog').waitFor();
    assert(await page.locator('[role="tab"][aria-selected="true"]').evaluate(tab => tab === document.activeElement));
    await page.keyboard.press('Escape');
    await page.getByRole('dialog').waitFor({state:'hidden'});
    assert.equal(
      await page.evaluate(() => document.activeElement?.getAttribute('data-action')),
      'open-settings',
      'closing Settings modal must restore focus to trigger button',
    );

    await page.locator('button[data-action="new-session"]').click();
    await page.locator('[data-action="conversation-actions"]').waitFor();

    const access = page.locator('[data-action=permission-options]');
    await access.waitFor();
    const initial = await access.getAttribute('data-permission');
    assert(await access.isDisabled(), 'a registered device cannot change owner permissions');
    assert.equal(await access.getAttribute('aria-haspopup'), null);
    await resize('narrow');
    const label = access.locator('span');
    assert(await label.isVisible());
    assert(await label.evaluate(el => el.scrollWidth <= el.clientWidth));
    assert.equal(await access.locator('[data-icon="chevron-down"]:visible').count(), 0);
    await page.screenshot({path:join(serviceReport, 'paired-sandbox.png')});
    await resize('wide');
    assert.equal(await access.getAttribute('data-permission'),initial);
    assert.equal(await page.locator('.rsi-permission-menu').isVisible(),false);

    await (await openComposerFileChooser(page)).setFiles({
      name: 'notes.txt',
      mimeType: 'text/plain',
      buffer: Buffer.from('Workbench streaming attachment check\n', 'utf8'),
    });
    await page.locator('.rsi-chip').waitFor({ state: 'visible' });

    const images = [['same.png', 3], ['same.png', 7], ['alias.png', 3]];
    for (const [index, [filename, width]] of images.entries()) {
      const buffer = await page.evaluate(async width => {
        const canvas = document.createElement('canvas');
        canvas.width = width;
        canvas.height = width;
        const ctx = canvas.getContext('2d');
        ctx.fillStyle = width === 3 ? '#0d9488' : '#e87914';
        ctx.fillRect(0, 0, width, width);
        const png = await new Promise(done => canvas.toBlob(done));
        return [...new Uint8Array(await png.arrayBuffer())];
      }, width);
      await (await openComposerFileChooser(page)).setFiles({
        name:filename, mimeType:'image/png', buffer:Buffer.from(buffer),
      });
      await page.locator('.rsi-attachment-thumb').nth(index).waitFor();
    }
    const chips = page.locator('.rsi-chip:has(.rsi-attachment-thumb)');
    const ids = await chips.evaluateAll(nodes => nodes.map(el => el.dataset.fileId));
    assert.equal(ids[0], ids[2]);
    assert.notEqual(ids[0], ids[1]);
    await resize('narrow');
    assert(await chips.evaluateAll(items => {
      const width = items[0].parentElement.clientWidth;
      const span = items.at(-1).getBoundingClientRect().right - items[0].getBoundingClientRect().left;
      return span <= width && items.every(el => {
        const preview = el.querySelector('.rsi-attachment-thumb');
        const remove = el.querySelector('.rsi-chip-remove');
        const a = preview.getBoundingClientRect();
        const b = remove.getBoundingClientRect();
        const name = preview.querySelector('img').alt;
        return el.scrollWidth <= el.clientWidth && a.width === 64 && a.height === 64 &&
          b.width >= 44 && b.height >= 44 && a.right <= b.left &&
          preview.title.includes(name) && preview.getAttribute('aria-label').includes(name) &&
          remove.getAttribute('aria-label').includes(name);
      });
    }), 'three named previews and separate removal targets fit in one narrow view');
    const lastPreview = chips.last().locator('.rsi-attachment-thumb');
    await lastPreview.press('Enter');
    const viewer = page.locator('dialog.rsi-image-lightbox');
    await viewer.waitFor();
    assert.equal(await viewer.locator('img').getAttribute('alt'), 'alias.png');
    await page.keyboard.press('Escape');
    await viewer.waitFor({state:'hidden'});
    assert(await lastPreview.evaluate(el => el === document.activeElement));
    await page.keyboard.press('Tab');
    assert(await chips.last().locator('.rsi-chip-remove').evaluate(el => el === document.activeElement));
    await page.screenshot({path:join(serviceReport, 'attachments-narrow.png')});
    await resize('wide');
    const sentImages = page.locator('.rsi-sent-image-thumb img');
    const verifyImages = async () => {
      const displayed = await sentImages.evaluateAll(async list => {
        await Promise.all(list.map(img => img.decode()));
        return list.map(img => [img.alt, img.naturalWidth]);
      });
      assert.deepEqual(displayed, images);
      const sizes = await sentImages.evaluateAll(list => list.map(img => {
        const button = img.closest('button').getBoundingClientRect();
        return [button.width, button.height];
      }));
      assert(sizes.every(([width,height]) => width >= 44 && height >= 44), JSON.stringify(sizes));
    };

    await page.locator('[data-composer-input]').fill('Show a Markdown example');
    await page.locator('button[data-action="send-prompt"]').click();

    await waitUntil(async () => {
      const text = await page.locator('.rsi-entry-assistant').first().textContent().catch(() => '');
      return service.provider.requests.length >= 1 && text.includes('Unicode 界');
    }, 'mounted DOM Markdown turn completion');
    assert.equal(await page.evaluate(() => window.markdownExecuted), undefined, 'untrusted script in markdown never executes');
    assert(
      exchanges.some(e => e.path === '/api/v2/media/publish-file' && e.status === 200),
      'expected 200 from /api/v2/media/publish-file',
    );

    await verifyImages();
    const missing = page.locator('.rsi-md-image-alt', {hasText:'Image unavailable · Missing preview'});
    await missing.waitFor();
    assert.equal(await missing.evaluate(el => el.closest('button') === null), true);
    const chart = page.locator('.rsi-md-image-btn');
    assert.equal(await chart.count(), 1);
    await chart.click();
    const preview = page.locator('dialog.rsi-image-lightbox');
    await preview.waitFor();
    const image = preview.locator('img');
    await image.evaluate(el => el.decode());
    assert.equal(await image.getAttribute('alt'), 'Remote alt text');
    assert.equal(await image.evaluate(el => el.naturalWidth), 240);
    assert(service.provider.imageRequests.some(r => r.path === '/missing.png'));
    assert(service.provider.imageRequests.every(r => r.referer === null));
    await page.keyboard.press('Escape');
    await preview.waitFor({state:'hidden'});
    await page.screenshot({path:join(serviceReport,'attachments.png')});
    const originalSession = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
    assert(originalSession);

    const prompts = ['Which accent should the workspace use?', 'What matters for this change?'];
    const answers = ['Teal', 'High contrast clarity'];
    const verifyReplies = async () => {
      const question = await revealTool(page, 'ask_user', 2);
      const summary = question.locator('summary');
      assert.equal((await summary.innerText()).trim(), 'Your reply');
      if (!await question.evaluate(el => el.open)) await summary.press('Enter');
      const record = question.locator('.rsi-question-record');
      await record.waitFor();
      assert.deepEqual(await record.locator('dt').allTextContents(), prompts);
      assert.deepEqual(await record.locator('dd').allTextContents(), answers);
    };
    await page.locator('[data-composer-input]').fill('Please ask a question about [same.png]');
    await page.locator('button[data-action="send-prompt"]').click();
    await page.locator('.rsi-interaction-card[data-question-id]').waitFor({ state: 'visible' });
    const waiting = await revealTool(page, 'ask_user', 2);
    await waiting.getByText('Waiting for reply', {exact:true}).waitFor();
    await waiting.locator('summary').press('Enter');
    await waiting.locator('p').last().waitFor();
    assert.deepEqual(await waiting.locator('p').allTextContents(), prompts);
    await page.locator('.rsi-interaction-card[data-question-id] button', { hasText: answers[0] }).click();
    await page.getByRole('textbox',{name:prompts[1]}).fill(answers[1]);
    await page.locator('.rsi-interaction-card[data-question-id] button[type="submit"]').click();

    await waitUntil(async () => {
      const count = await page.locator('.rsi-entry-assistant').count();
      if (count < 2) return false;
      const lastText = await page.locator('.rsi-entry-assistant').nth(count - 1).textContent().catch(() => '');
      return lastText.includes('The tool result has been reviewed');
    }, 'multi-question answer settlement');
    assert.deepEqual(JSON.parse(modelReply).answers, answers);
    await verifyReplies();
    await page.screenshot({path:join(serviceReport, 'question-replies.png')});

    await verifyImages();

    // Fork through completed turn via the mounted "Fork Here" button in the transcript!
    const sessionsBeforeFork = await page.locator('.rsi-session-item').count();
    await page.locator('button[data-action="fork-turn"]').first().click();
    await waitUntil(async () => (await page.locator('.rsi-session-item').count()) > sessionsBeforeFork, 'UI fork creation');

    await page.locator('[data-composer-input]').fill('Continue from forked turn');
    await page.locator('button[data-action="send-prompt"]').click();
    await waitUntil(async () => {
      const entries = await page.locator('.rsi-entry-assistant').allTextContents();
      return entries.some(t => t.includes('Continue from forked turn'));
    }, 'forked turn DOM completion');

    await page.screenshot({ path: join(serviceReport, 'conversation-light.png') });
    const fork = await page.locator('.rsi-session-item.is-active').getAttribute('data-session-id');
    assert(fork && fork !== originalSession);
    await page.locator('.rsi-session-item[data-session-id="' + originalSession + '"]').click();
    await page.locator('.rsi-entry-user').filter({hasText:'[same.png]'}).nth(1).waitFor();
    await verifyImages();
    await verifyReplies();
    await page.locator('.rsi-session-item[data-session-id="' + fork + '"]').click();
    await page.locator('.rsi-entry-user').filter({hasText:'Continue from forked turn'}).waitFor();
    await verifyConversationDrafts(page);

    await verifySignOut(page, join(serviceReport, 'sign-out-retry.png'));

    assert.deepEqual(errors, []);
    await writeFile(join(serviceReport, 'exchanges.json'), JSON.stringify(exchanges, null, 2));
    results.push({ browser: name, version: browser.version(), status: 'passed', requests: service.provider.requests.length });
  } catch (error) {
    await recordTaskFailure(page, serviceReport, { error: String(error), errors, exchanges });
    throw error;
  } finally {
    await context?.close().catch(() => {});
    await browser.close();
    await service.close();
  }
}

await writeFile(join(report, 'results.json'), JSON.stringify({ family: paired.family, results }, null, 2));
await closePaired();
