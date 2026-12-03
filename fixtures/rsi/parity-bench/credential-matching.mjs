import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join } from 'node:path';
import { compileOwnedWorkbenchAssets } from '../../../apps/web/scripts/build-workbench.mjs';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const plugin = await readFile(join(process.argv[2], 'packages/client/ui-secret-mask/lib/client.js'), 'utf8');
const assets = await compileOwnedWorkbenchAssets();
const browser = await chromium.launch(launchBrowserOptions());
try {
  const page = await browser.newPage();
  await page.route('http://benchmark.invalid/**', route => {
    const path = new URL(route.request().url()).pathname.slice(1);
    if (!path) return route.fulfill({ contentType: 'text/html', body: '<title>Paired credential matching</title>' });
    const body = path === 'reference.js' ? plugin : assets.get(path);
    assert(body, `unexpected resource ${path}`);
    return route.fulfill({ contentType: 'text/javascript', body });
  });
  await page.goto('http://benchmark.invalid');
  const result = await page.evaluate(async () => {
    let reference;
    // Capture the actual matcher registered by the release plugin. No component is mounted.
    window.__ModuleLoader__ = { load({ factory }) {
      factory(() => ({})).apply({
        effect() {}, slots: { inject() {} },
        uiConversation: { userText: { register(rule) { reference = rule; } } },
      });
    } };
    await import('/reference.js');
    const { CredentialScanner } = await import('/assets/features/secret-mask/credential-scanner.js');
    const { formatTables } = await import('/assets/features/secret-mask/format-tables.js');
    const native = new CredentialScanner(formatTables());
    const samples = [
      'Explain the folder structure.', 'https://guest:example-credentials@host.invalid/',
      'ghp_' + 'a'.repeat(36), 'KEY=value\nno recognized credential here',
      'sk-' + 'a1'.repeat(16) + ' ghp_' + 'b'.repeat(36),
      '检查配置文件并保留缩进。', '-----BEGIN PRIVATE KEY-----\nexample\n-----END PRIVATE KEY-----',
      'sk-sk-sk-prefix-without-a-number',
    ];
    const corpus = Array.from({ length: 5000 }, (_, i) => `${i} ${samples[i % samples.length]}`);
    function ranges(scanner, text, referenceShape) {
      const found = [];
      for (let pos = 0, hit; (hit = scanner.match(text, pos)); pos = hit.end) {
        found.push([hit.start, hit.end, referenceShape ? hit.data.masked : hit.masked]);
      }
      return found;
    }
    let expected = 0;
    for (const text of corpus) {
      const a = ranges(reference, text, true);
      const b = ranges(native, text, false);
      if (JSON.stringify(a) !== JSON.stringify(b)) throw Error('Different credential projection');
      expected += a.length;
    }
    function measure(scanner) {
      let count = 0;
      const start = performance.now();
      for (let pass = 0; pass < 8; pass++) {
        for (const text of corpus) {
          for (let pos = 0, hit; (hit = scanner.match(text, pos)); pos = hit.end) count++;
        }
      }
      const elapsed = (performance.now() - start) / 8;
      if (count !== expected * 8) throw Error('Inconsistent timed workload');
      return elapsed;
    }
    const samplesMs = { native: [], reference: [] };
    for (let i = 0; i < 11; i++) {
      for (const name of i % 2 ? ['reference', 'native'] : ['native', 'reference']) {
        const elapsed = measure(name === 'native' ? native : reference);
        if (i >= 2) samplesMs[name].push(elapsed);
      }
    }
    const median = values => [...values].sort((a, b) => a - b)[Math.floor(values.length / 2)];
    const nativeMs = median(samplesMs.native), referenceMs = median(samplesMs.reference);
    return { workload: 'credential_matching', messages: corpus.length, matches: expected,
      samples_ms: samplesMs, native_median_ms: nativeMs, reference_median_ms: referenceMs,
      ratio: referenceMs / nativeMs };
  });
  console.log(JSON.stringify({ ...result, browser: browser.version(), platform: process.platform }));
} finally {
  await browser.close();
}
