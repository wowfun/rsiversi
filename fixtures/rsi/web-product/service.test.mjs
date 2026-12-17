import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, mkdir, writeFile, readFile, rm, access } from "node:fs/promises";
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';
import {verifyPairing} from './pairing.mjs';
import cp, { spawnSync } from "node:child_process";
import { syncBuiltinESMExports } from "node:module";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { tmpdir } from "node:os";
import {pathToFileURL} from 'node:url';
import { startService } from "./service.mjs";
import {deepseekProfile} from './live-limits.mjs';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';

function certificateOrPrivateDirectory(program,args,options) {
  if(program==='powershell.exe'){
    assert.equal(process.platform,'win32');
    assert.deepEqual(args.slice(0,3),['-NoProfile','-NonInteractive','-Command']);
    assert.equal(args[3], readFileSync(new URL('../windows-product-home.ps1', import.meta.url), 'utf8'));
    assert.equal(options.env.HOME, join(options.env.RSI_FIXTURE_ROOT, 'home'));
    assert.equal(options.env.RSI_FIXTURE_DIRECTORY, join(options.env.RSI_FIXTURE_ROOT, 'config', 'rsiversi'));
  }else assert.equal(program,'openssl');
  return {status:0,stdout:'',stderr:''};
}

test("asset rejection stops only a published Host before removing its private home", async t => {
  const assets = await mkdtemp(join(tmpdir(), 'rsi-rejection-'));
  const homes = [];
  const commands = [];
  try {
    await writeFile(join(assets, 'index.html'), '');
    await writeFile(join(assets, 'workbench.tree'), '');
    t.mock.method(cp, 'spawnSync', (_, args, {cwd, env}) => {
      assert.equal(env.RSI_PERSONAL_HOME, join(cwd, 'home'));
      const owner = join(env.XDG_STATE_HOME, 'rsiversi/session-host');
      if (args[0] === 'host') {
        commands.push(args.slice(1));
        if (args[1] === 'stop') assert.equal(readFileSync(join(owner, 'owner.json'), 'utf8'), '{}');
        return {status:0, stdout:cwd === homes[0] ? 'running' : 'stopped'};
      }
      homes.push(cwd);
      if (homes.length === 1) {
        mkdirSync(owner, {recursive:true});
        writeFileSync(join(owner, 'owner.json'), '{}');
      }
      const stderr = homes.length === 4 ? 'workbench runtime assets' : 'HTTP listener activation failed: check Web assets';
      return {status:2, stdout:'', stderr};
    });
    syncBuiltinESMExports();
    assert.equal((await verifyPairing('fixture', assets)).length, 5);
    assert.deepEqual(commands, [['stop']]);
    for (const home of homes) await assert.rejects(access(home), {code:'ENOENT'});
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    await rm(assets, {recursive:true,force:true});
  }
});

test("forced rejection cleanup preserves the admission and graceful stop failures", async t => {
  const assets = await mkdtemp(join(tmpdir(), 'rsi-rejection-'));
  const stops = [];
  let home;
  try {
    await writeFile(join(assets, 'index.html'), '');
    t.mock.method(cp, 'spawnSync', (_, args, {cwd, env}) => {
      if (args[0] === 'host') {
        stops.push(args.slice(1));
        return {status:args.includes('--force') ? 0 : 1, stderr:'graceful stop failed'};
      }
      home = cwd;
      const owner = join(env.XDG_STATE_HOME, 'rsiversi/session-host');
      mkdirSync(owner, {recursive:true});
      writeFileSync(join(owner, 'owner.json'), '{}');
      return {status:2, stdout:'', stderr:'wrong admission failure'};
    });
    syncBuiltinESMExports();
    await assert.rejects(verifyPairing('fixture', assets), error => {
      assert.match(error.cause.message, /wrong admission failure/);
      assert.match(error.errors[1].errors[0].message, /graceful stop failed/);
      return true;
    });
    assert.deepEqual(stops, [['stop'], ['stop', '--force']]);
    await assert.rejects(access(home), {code:'ENOENT'});
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    if (home) await rm(home, {recursive:true,force:true});
    await rm(assets, {recursive:true,force:true});
  }
});

test("deterministic provider keeps user routing and Tool continuation separate from appended contexts", async t => {
  const report = await mkdtemp(join(tmpdir(), 'rsi-provider-round-'));
  const finished = new Error('provider assertions complete');
  try {
    t.mock.method(cp, 'spawnSync', certificateOrPrivateDirectory);
    syncBuiltinESMExports();
    await assert.rejects(startService({binary:'unused', assets:report, report,
      async configure({provider}) {
        const user = content => ({role:'user', content});
        const request = async messages => {
          const response = await fetch(`${provider.origin}/v1/chat/completions`, {
            method:'POST', body:JSON.stringify({model:'fixture-model', messages}),
          });
          assert.equal(response.status, 200);
          const first = (await response.text()).split('\n').find(line => line.startsWith('data: '));
          return JSON.parse(first.slice(6)).choices[0].delta;
        };
        const input = user('WORKFLOW_FIXTURE_COMPLETE');
        const contexts = [user('Current time sampled before this model request: fixture'), user('Current runtime context: fixture')];
        const initial = await request([input, ...contexts]);
        assert.equal(initial.tool_calls[0].function.name, 'run_workflow');
        assert.match(JSON.parse(initial.tool_calls[0].function.arguments).script, /Collect evidence/);
        const next = await request([user('WORKFLOW_FIXTURE_CANCEL'), {role:'assistant', content:'Earlier turn complete'}, input, ...contexts]);
        assert.match(JSON.parse(next.tool_calls[0].function.arguments).script, /Collect evidence/);
        const continuation = await request([input, ...contexts, {role:'assistant', tool_calls:initial.tool_calls}, {role:'tool', content:'{}'}, user('Refreshed context')]);
        assert.equal(continuation.content, 'The tool result has been reviewed. The conversation can continue.');
        const child = await request([input, {role:'assistant', content:'Earlier turn complete'}, user('WORKFLOW_CHILD_LEFT'), ...contexts]);
        assert.equal(child.tool_calls[0].function.name, 'report_result');
        assert.deepEqual(JSON.parse(child.tool_calls[0].function.arguments), {n:19});
        throw finished;
      },
    }), error => error === finished);
  } finally {
    t.mock.restoreAll(); syncBuiltinESMExports();
    await rm(report, {recursive:true, force:true});
  }
});

test("embedded browser registers Windows devices before Service start and keeps the private home across Profile replacement", async t => {
  const report = await mkdtemp(join(tmpdir(), "rsi-embedded-adapter-"));
  let service;
  const calls = [];
  let configuredHost, configuredSource;
  try {
    t.mock.method(cp, 'spawnSync', (program, args, options) => {
      if (program !== 'embedder') return certificateOrPrivateDirectory(program, args, options);
      calls.push(args);
      assert.equal(options.env.DEEPSEEK_API_KEY, undefined);
      assert.deepEqual(args.slice(0, 2), ['--profile', process.platform === 'win32' ? 'fixture-devices' : 'devices']);
      assert.equal(options.env.RSI_PERSONAL_HOME, options.env.HOME);
      if(process.platform === 'win32') {
        const devices = readFileSync(join(options.env.XDG_CONFIG_HOME,'rsiversi/application-profiles/fixture-devices/application.profile.toml'),'utf8');
        assert.match(devices,/host_profile = "fixture"/);
        assert.match(devices,/plugin = "rsi.application.devices"/);
      }
      return {status:0, stdout:JSON.stringify(args[2] === 'register' ? {id:'device'} : {revision:'1'}), stderr:''};
    });
    t.mock.method(cp, 'spawn', (program, args, {env}) => {
      assert.equal(program, 'embedder');
      assert.equal(env.DEEPSEEK_API_KEY, 'synthetic');
      assert.equal(env.RSI_PERSONAL_HOME, env.HOME);
      assert.deepEqual(args.slice(0, 2), ['--profile', 'browser-fixture']);
      assert(!args.includes('--assets'));
      assert.equal(calls.length, process.platform === 'win32' ? 3 : 0, 'Windows registration completes before embedded ownership starts');
      const child = Object.assign(new EventEmitter(), {stdout:new PassThrough(), stderr:new PassThrough(),pid:4321,exitCode:null,signalCode:null});
      child.kill = () => { child.exitCode=0; child.emit('exit',0,null); };
      setImmediate(()=>child.stdout.write('{"event":"serving"}\n'));
      return child;
    });
    syncBuiltinESMExports();
    service = await startService({binary:'embedder', assets:report, report, embedded:true, registrationLabel:'embedded', deepseekKey:'synthetic',
      async configure({config}) {
        const profile = await readFile(join(config, 'application-profiles/browser-fixture/application.profile.toml'), 'utf8');
        assert.match(profile, /plugin = "rsi.web.assets"/);
        assert.match(profile, /plugin = "fixture.browser.serve"/);
        configuredHost=join(config,'host-profiles/fixture/host.profile.toml');
        configuredSource=deepseekProfile('fixture-model',{context_window_tokens:128000,default_output_reserve_tokens:4096,max_output_reserve_tokens:16384});
        await writeFile(configuredHost,configuredSource);
      }});
    const configured=await readFile(configuredHost,'utf8');
    assert.equal(configured, configuredSource);
    await access(join(service.home, 'Documents'));
    assert.deepEqual(service.registration, {id:'device'});
    assert.deepEqual(service.foregroundPids,[4321]);
    await service.close();
    assert.deepEqual(service.foregroundPids,[]);
    service = undefined;
    assert.deepEqual(calls.map(args=>args.slice(2)), [
      ['register','embedded'], ['configuration','list'], ['configuration','grant','device','1'],
    ]);
  } finally {
    try { await service?.close(); }
    finally { t.mock.restoreAll(); syncBuiltinESMExports(); await rm(report,{recursive:true,force:true}); }
  }
});

test("renderer watch uses ordinary Web launch and a disjoint relative package recipe", async t => {
  const directory = await mkdtemp(join(tmpdir(), "rsi-renderer-recipe-"));
  let service;
  try {
    const assets = join(directory, 'assets');
    await mkdir(assets);
    t.mock.method(cp, 'spawnSync', program => {
      assert.notEqual(program, 'openssl', 'the local Web launcher owns its loopback listener');
      return {status:0, stdout:'stopped\n', stderr:''};
    });
    let port = 43210;
    t.mock.method(cp, 'spawn', (_program, args) => {
      assert.deepEqual(args, ['--watch','web','--port','0','--no-open']);
      const child = Object.assign(new EventEmitter(), {stdout:new PassThrough(), stderr:new PassThrough(),exitCode:null});
      child.kill = () => { child.exitCode=0; child.emit('exit',0,null); };
      const next = port++;
      setImmediate(()=>child.stdout.write(`rsi web: http://127.0.0.1:${next}#rsi-launch=fixture-${next}\n`));
      return child;
    });
    syncBuiltinESMExports();
    let config;
    service = await startService({binary:'fixture', assets, report:directory, watchAssets:true,
      defaultWorkspace:true, configure(value) { config=value.config; }});
    assert.equal(service.workspace, join(service.home, 'Documents', 'RSIversi', 'default-workspace'));
    await access(service.workspace);
    await assert.rejects(access(join(config, 'application-profiles/browser-fixture')), {code:'ENOENT'});
    assert.equal(service.origin,'http://127.0.0.1:43210');
    assert.equal(new URL(service.launchUrl).hash,'#rsi-launch=fixture-43210');
    await service.restart();
    assert.equal(service.origin,'http://127.0.0.1:43211');
    assert.equal(service.launchUrl,'http://127.0.0.1:43211#rsi-launch=fixture-43211');
    const document = await readFile(join(config,'rsi.toml'),'utf8');
    assert.match(document, /\[sources\.web\]/);
    assert.match(document, /inputs = \["assets\/standard.js","assets\/file-preview.js","assets\/ui-renderers.json"\]/);
    assert.match(document, /output = "web-package\/package.json"/);
    assert.equal(service.developmentHttp,true);
  } finally {
    try { await service?.close(); }
    finally {
      t.mock.restoreAll(); syncBuiltinESMExports();
      await rm(directory,{recursive:true,force:true});
    }
  }
});

test("recovery and tasks retain leased binary identity without copying it when browser startup fails", async () => {
  const directory = await mkdtemp(join(tmpdir(), "rsi-binary-evidence-"));
  try {
    const binary = join(directory, "fixture");
    const bytes = "unused executable\n";
    await writeFile(binary, bytes, { mode: 0o700 });
    const family = 'a'.repeat(64);
    const name=process.platform==='win32'?'rsi.exe':'rsi';
    await writeFile(join(directory, 'receipt.json'), JSON.stringify({format:2,kind:'web',family_sha256:family,artifacts:{[name]:createHash('sha256').update(bytes).digest('hex')}}));
    const preload=join(directory,'lease-stub.mjs');
    await writeFile(preload,`import cp from 'node:child_process';import {syncBuiltinESMExports} from 'node:module';
      const launch=cp.spawn;cp.spawn=(binary,args,options)=>launch(binary,args[0]==='fixture-lease'?['-e',"process.stdout.write('ready\\\\n');process.stdin.resume();"]:args,options);syncBuiltinESMExports();`);
    await writeFile(join(directory, 'rsi-build.json'), JSON.stringify({format:1,family_sha256:family}));
    for (const probe of ["export-verify", "terminal-verify"]) {
      const report = join(directory, probe);
      const result = spawnSync(process.execPath, ['--import',pathToFileURL(preload).href,join(import.meta.dirname, `${probe}.mjs`)], {
        env: { ...process.env, NODE_OPTIONS:'', RSI_PAIRED_BUNDLE:'', RSI_APP_TOOLS_BINARY:process.execPath, RSI_WEB_BINARY: binary, RSI_WEB_ASSETS: directory,
          RSI_WEB_REPORT: report, RSI_WEB_BROWSER: "chromium", PLAYWRIGHT_BROWSERS_PATH: join(directory, "absent-browsers") },
        encoding: "utf8", timeout: 15_000,
      });
      assert.equal(result.status, 1, result.error?.message ?? result.stderr);
      assert.match(result.stderr, /Executable doesn't exist/, "fixture reaches the forced browser-startup failure");
      assert.deepEqual(JSON.parse(await readFile(join(report, "binary.json"), "utf8")), {
        sha256: createHash("sha256").update(bytes).digest("hex"),
      });
      assert.equal(await readFile(binary, "utf8"), bytes);
      await assert.rejects(access(join(report, "rsi")), {code:"ENOENT"});
    }
  } finally { await rm(directory, { recursive: true, force: true }); }
});

test("startup preserves its bad readiness reply when child cleanup also fails", async t => {
  const directory = await mkdtemp(join(tmpdir(), "rsi-service-failure-"));
  const launch = cp.spawn;
  const stops = [];
  try {
    const binary = join(directory, "fixture");
    t.mock.method(cp, 'spawnSync', (program, args, options) => {
      if (program === binary) {
        stops.push({args, timeout: options.timeout});
        return {status:0, stdout:'stopped\n', stderr:''};
      }
      return certificateOrPrivateDirectory(program,args,options);
    });
    t.mock.method(cp, 'spawn', (program, args, options) => {
      assert.equal(program, binary);
      const child=launch(process.execPath, ['-e', "process.stdout.write('invalid-readiness\\n');setInterval(()=>{},1000);"], options);
      const kill=child.kill.bind(child);child.kill=()=>kill('SIGKILL');return child;
    });
    syncBuiltinESMExports();
    await assert.rejects(startService({ binary, assets: directory, report: directory,
      async configure({config}) {
        const owner = join(config, '../../state/rsiversi/session-host');
        await mkdir(owner, {recursive:true});
        await writeFile(join(owner, 'owner.json'), '{}');
      }}), error => {
      assert(error instanceof AggregateError);
      assert(error.cause instanceof SyntaxError, "original invalid readiness reply must remain inspectable");
      assert.equal(error.errors[0], error.cause);
      assert(error.errors[1] instanceof AggregateError);
      assert.match(String(error.errors[1].errors[0]), /Service cleanup failed.*SIGKILL/);
      return true;
    });
    assert.deepEqual(stops.map(stop => stop.args), [['host', 'stop']]);
    assert(stops[0].timeout > 75_000, 'the CLI owns its full graceful drain and exit deadline');
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    await rm(directory, { recursive: true, force: true });
  }
});

test("a foreground Host that exits before publication starts no status or stop subprocess", async t => {
  const report = await mkdtemp(join(tmpdir(), 'rsi-foreground-startup-'));
  const launch = cp.spawn;
  let statusCalls = 0;
  try {
    t.mock.method(cp, 'spawnSync', (program, args, options) => {
      if (program !== 'fixture') return certificateOrPrivateDirectory(program, args, options);
      statusCalls++;
      return {status:0, stdout:'stopped\n', stderr:''};
    });
    t.mock.method(cp, 'spawn', (_program, args, options) => {
      assert.deepEqual(args, ['host','serve','--profile','fixture']);
      return launch(process.execPath, ['-e','process.exitCode = 1'], options);
    });
    syncBuiltinESMExports();
    await assert.rejects(startService({binary:'fixture',assets:report,report,localWeb:true,foregroundHost:true,
      async configure({workspace}) {
        const directory = join(workspace, '..', 'state/rsiversi/session-host');
        await mkdir(directory, {recursive:true});
        await writeFile(join(directory, 'owner.json'), JSON.stringify({pid:process.pid}));
      }}), /fixture foreground Host exited during startup/);
    assert.equal(statusCalls, 0);
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    await rm(report, {recursive:true,force:true});
  }
});

test("failed admission before Host creation preserves its primary error without stopping an absent owner", async t => {
  const directory = await mkdtemp(join(tmpdir(), "rsi-service-admission-"));
  const launch = cp.spawn;
  const commands = [];
  try {
    const binary = join(directory, "fixture");
    t.mock.method(cp, 'spawnSync', (program, args, options) => {
      if (program === binary) {
        commands.push(args);
        return {status:0, stdout:'stopped\n', stderr:''};
      }
      return certificateOrPrivateDirectory(program,args,options);
    });
    t.mock.method(cp, 'spawn', (program, args, options) => {
      assert.equal(program, binary);
      return launch(process.execPath, ['-e', "process.stderr.write('fixture admission rejected');process.exitCode=1;"], options);
    });
    syncBuiltinESMExports();
    await assert.rejects(startService({binary, assets:directory, report:directory}), error => {
      assert(!(error instanceof AggregateError), "absent Host must not create a cleanup failure");
      assert.match(error.message, /Service exited before readiness: fixture admission rejected/);
      return true;
    });
    assert.deepEqual(commands, []);
    await assert.rejects(access(join(directory, 'service.stderr.log')), {code:'ENOENT'});
  } finally {
    t.mock.restoreAll();
    syncBuiltinESMExports();
    await rm(directory, {recursive:true, force:true});
  }
});

test('Windows forced termination records its outcome without masking a bad readiness reply', {skip:process.platform!=='win32'}, async t=>{
  const directory=await mkdtemp(join(tmpdir(),'rsi-windows-cleanup-')),launch=cp.spawn;
  try{
    t.mock.method(cp,'spawnSync',(program,args,options)=>program==='fixture'?{status:0,stdout:'stopped\n',stderr:''}:certificateOrPrivateDirectory(program,args,options));
    t.mock.method(cp,'spawn',(_program,_args,options)=>launch(process.execPath,['-e',"process.stdout.write('invalid-readiness\\n');setInterval(()=>{},1000)"],options));
    syncBuiltinESMExports();
    await assert.rejects(startService({binary:'fixture',assets:directory,report:directory}),SyntaxError);
    const outcome=JSON.parse(await readFile(join(directory,'service-process-shutdown.json'),'utf8'));
    assert.equal(outcome.mode,'windows-terminate-process');assert.equal(outcome.signal,'SIGTERM');
  }finally{t.mock.restoreAll();syncBuiltinESMExports();await rm(directory,{recursive:true,force:true})}
});


test('manual receipt connection submits JSON receipt and verifies HttpOnly session cookie', async () => {
  const {connectWithDeviceReceipt} = await import('./workbench-browser.mjs');
  const actions = [];
  const page = {
    goto: async (origin, options) => actions.push(['goto', origin, options.waitUntil]),
    locator: selector => ({
      fill: async value => actions.push(['fill', selector, value]),
      click: async options => actions.push(['click', selector, options.noWaitAfter]),
    }),
    waitForURL: async (predicate, options) => {
      assert.equal(predicate(new URL('https://127.0.0.1:8443/document/')), true);
      actions.push(['url', '/document/', options.waitUntil]);
    },
    url: () => 'https://127.0.0.1:8443/',
    waitForFunction: async () => actions.push(['mounted']),
    evaluate: async () => '',
  };
  await connectWithDeviceReceipt(page, 'https://127.0.0.1:8443', { id: 'device', token: 'secret' });
  assert.deepEqual(actions, [
    ['goto', 'https://127.0.0.1:8443', 'commit'],
    ['fill', '#receipt', '{"id":"device","token":"secret"}'],
    ['click', '#connect-button', true], ['mounted'],
  ]);
});
