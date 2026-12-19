import assert from 'node:assert/strict';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
import childProcess from 'node:child_process';
import { syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { desktopPage, fitDesktopView, prepareDesktop } from './desktop-workbench.mjs';
import { waitForDefaultWorkspace } from './idle-workbench.mjs';
import { closeReferenceDesktop, configureReferenceWorkspace, launchShell } from './shell-process.mjs';

test('the native shell starts directly with an isolated default configuration', async t => {
  const home = await mkdtemp(join(tmpdir(), 'paired-defaults-'));
  t.after(() => rm(home, {recursive:true, force:true}));
  const calls = [];
  const spawn = childProcess.spawn;
  t.mock.method(childProcess, 'spawn', (_, args, options) => {
    calls.push(args);
    return spawn(process.execPath, ['-e', 'console.log("rsi web: http://localhost/")'], options);
  });
  t.mock.method(childProcess, 'execFileSync', (_, args) => calls.push(args));
  syncBuiltinESMExports();
  t.after(() => { t.mock.restoreAll(); syncBuiltinESMExports(); });
  const shell = launchShell({ product:'native', home, binary:'rsi', assets:home });
  try {
    await shell.ticket;
    assert.deepEqual(calls, [[...shell.homes, 'web', '--port', '0', '--no-open', '--assets', home]]);
    assert.equal(shell.homes.includes('--config-home'), false);
    assert.equal(shell.env.XDG_CONFIG_HOME, join(home, 'config'));
    assert.equal(shell.env.RSI_PERSONAL_HOME, home);
  } finally {
    await shell.close();
  }
});

async function referenceConfig(home) {
  const config = (await readdir(home)).find(file => file.endsWith('.yml'));
  return readFile(join(home, config), 'utf8');
}

test('paired launches opt out of telemetry and isolate the development desktop', async t => {
  const home = await mkdtemp(join(tmpdir(), 'paired-launch-'));
  t.after(() => rm(home, {recursive:true, force:true}));
  const cli = join(home, 'apps', 'cli', 'lib');
  const electron = join(home, 'apps', 'desktop', 'node_modules', 'electron');
  await mkdir(cli, {recursive:true});
  await mkdir(electron, {recursive:true});
  await writeFile(join(electron, 'index.js'), 'module.exports = "fixture";');
  await writeFile(join(cli, 'bin.js'), 'console.log("rsi web: http://localhost/");');
  const web = launchShell({product:'reference', home, reference:home});
  try {
    await web.ticket;
    const {options} = await prepareDesktop(home, home, {locale:'en', theme:'light'});
    for (const env of [web.env, options.env]) {
      assert.equal(env.HOME, home);
      assert.equal(Object.entries(env).find(([name]) => name.endsWith('_TELEMETRY_DISABLED'))?.[1], '1');
    }
    assert.equal(Object.entries(options.env).find(([name]) => name.endsWith('_OPEN_DEVTOOLS'))?.[1], '0');
    assert.ok(options.args.includes('--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE localhost, EXCLUDE 127.0.0.1, EXCLUDE [::1]'));
    assert.match(await referenceConfig(home), /^- id: remote-config\n  disabled: true$/m);
  } finally {
    await web.close();
  }
});

test('the Simplified Chinese document requests the matching reference locale', async t => {
  const home = await mkdtemp(join(tmpdir(), 'paired-locale-'));
  t.after(() => rm(home, {recursive:true, force:true}));
  await configureReferenceWorkspace(home, {locale:'zh-CN'});
  const config = await referenceConfig(home);
  assert.match(config, /^    preference: "zh"$/m);
  assert.doesNotMatch(config, /remote-config/);
});

test('reference shutdown confirms only the isolated application quit prompt', async () => {
  const forwarded = [];
  const dialog = { showMessageBox: async (...args) => { forwarded.push(args); return {response:1}; } };
  const other = { message:'Save changes?', buttons:['Quit','Cancel'] };
  let prompts;
  const owner = {};
  let closed = false;
  await closeReferenceDesktop({
    evaluate(fn, labels) {
      prompts = labels.map(([message, ...buttons]) => ({message, buttons}));
      fn({dialog}, labels);
    },
    async close() {
      assert.deepEqual(prompts.map(p => p.buttons), [['Quit','Cancel'], ['退出','取消']]);
      const [quit] = prompts;
      const reversed = { ...quit, buttons:['Cancel','Quit'] };
      for (const args of [[owner, other], [other], [reversed]]) {
        assert.equal((await dialog.showMessageBox(...args)).response, 1);
      }
      for (const question of prompts) {
        assert.equal((await dialog.showMessageBox(question)).response, 0);
        assert.equal((await dialog.showMessageBox(owner, question)).response, 0);
      }
      assert.deepEqual(forwarded, [[owner,other], [other], [reversed]]);
      closed = true;
    },
  });
  assert(closed);
});

test('an empty Electron profile defers credentials before entering the workbench', async () => {
  let step = 0;
  const welcome = {
    locator(selector) {
      return {
        first() { return this; },
        isVisible: () => selector === '#entry-actions #api-key',
        click() {
          assert.equal(selector, ['#entry-actions #api-key', '#key-actions #skip-key'][step++]);
        },
      };
    },
    getByRole() { return {isVisible: () => false}; },
  };
  const ready = {
    ...welcome,
    locator(selector) {
      return { first() { return this; }, isVisible: () => selector === '[data-composer-input]' };
    },
  };
  let probes = 0;
  const app = { windows() {
    assert.ok(++probes <= 3);
    return [step === 2 ? ready : welcome];
  }};
  assert.equal(await desktopPage(app), ready);
  assert.equal(await desktopPage(app), ready);
  assert.equal(step, 2);
});

test('desktop size matching preserves height when a fractional display skips a width', async () => {
  const view = {width:1440, height:900, density:1.75, theme:'light', locale:'en'};
  for (const skip of [false, true]) {
    const requests = [];
    let actual;
    const window = {
      getContentBounds: () => ({x:0, y:0, width:1270, height:821}),
      setContentBounds({x, y, width, height}) {
        requests.push([x, y, width, height]);
        // At this origin consecutive logical widths map to 1439 and 1441.
        actual = [skip && x === 0 && width === 1440 ? 1439 : width, height];
      },
      getContentSize: () => actual,
    };
    let disposed = false;
    const app = {async browserWindow() {
      return {
        evaluate: (fn, args) => fn(window, args),
        dispose() { disposed = true; },
      };
    }};
    const page = {
      async waitForFunction() { assert.deepEqual(actual, [1440, 900]); },
      async evaluate() { return view; },
    };
    assert.deepEqual(await fitDesktopView(app, page, view), view);
    assert(disposed);
    assert.deepEqual(requests, skip
      ? [[0,0,1440,900], [0,0,1441,900], [1,0,1440,900]]
      : [[0,0,1440,900]]);
  }
});

test('composer restoration can follow first paint with the sidebar closed', async () => {
  const title = '默认工作区';
  let visible = false;
  const selected = {
    waitFor() { visible = true; },
    innerText() { assert(visible); return title; },
  };
  const page = {
    getByRole(role, {name}) {
      assert.equal(role, 'button');
      assert.match('选择工作区', name);
      return { filter({hasText}) { assert.match(title, hasText); return selected; } };
    },
  };
  assert.equal(await waitForDefaultWorkspace(page), title);
});
