import assert from 'node:assert/strict';
import { hash } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { createRequire, stripTypeScriptTypes } from 'node:module';
import { join } from 'node:path';
import { launchBrowserOptions } from '../web-product/workbench-browser.mjs';

const { chromium } = createRequire(new URL('../web-product/package.json', import.meta.url))('playwright');
const plugin = await readFile(join(process.argv[2], 'packages/client/ui-secret-mask/lib/client.js'), 'utf8');
const release = process.argv[3];
const modules = new Map();
if (release) {
  const shell = await readFile(join(release, 'document/assets/workbench.js'), 'utf8');
  const link = /\/\/# sourceMappingURL=(sha256-([0-9a-f]{64})\.map)\s*$/.exec(shell);
  assert(link, 'missing linked credential source map');
  const bytes = await readFile(join(release, 'document/assets', link[1]));
  assert.equal(hash('sha256', bytes), link[2], 'credential source map digest mismatch');
  const { sources, sourcesContent } = JSON.parse(bytes);
  for (const [index, source] of sources.entries()) {
    const name = source.split('/src/features/secret-mask/')[1];
    if (name) modules.set(name, sourcesContent[index]);
  }
}
const browser = await chromium.launch(launchBrowserOptions());
try {
  const page = await browser.newPage();
  await page.route('http://benchmark.invalid/**', async route => {
    const path = new URL(route.request().url()).pathname.slice(1);
    if (!path) return route.fulfill({ contentType: 'text/html', body: '<title>Paired credential matching</title>' });
    let body = plugin;
    if (path !== 'reference.js') {
      assert(/^[a-z-]+\.ts$/.test(path), `unexpected resource ${path}`);
      const source = release ? modules.get(path) :
        await readFile(new URL('../../../apps/web/src/features/secret-mask/' + path, import.meta.url), 'utf8');
      assert(source, `missing matcher module ${path}`);
      body = stripTypeScriptTypes(source);
    }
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
    const { CredentialScanner } = await import('/credential-scanner.ts');
    const { formatTables } = await import('/format-tables.ts');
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
    return { workload: 'credential_matching', messages: corpus.length, matches: expected,
      samples_ms: samplesMs };
  });
  console.log(JSON.stringify({ ...result, browser: browser.version(), platform: process.platform }));
} finally {
  await browser.close();
}
