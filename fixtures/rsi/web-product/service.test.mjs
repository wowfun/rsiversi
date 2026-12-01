import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, mkdir, writeFile, readFile, rm, access } from "node:fs/promises";
import {readFileSync} from 'node:fs';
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
    assert.match(args[3], /DirectorySecurity/);
    assert.match(args[3], /SetAccessControl/);
    assert.match(options.env.RSI_FIXTURE_DIRECTORY, /config[\\/]rsiversi$/);
  }else assert.equal(program,'openssl');
  return {status:0,stdout:'',stderr:''};
}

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

test("embedded browser registers Windows devices with final private context before owning Service", async t => {
  const report = await mkdtemp(join(tmpdir(), "rsi-embedded-adapter-"));
  let service;
  const calls = [];
  let configuredHost, configuredSource, configuredContext;
  try {
    t.mock.method(cp, 'spawnSync', (program, args, options) => {
      if (program !== 'embedder') return certificateOrPrivateDirectory(program, args, options);
      calls.push(args);
      assert.deepEqual(args.slice(0, 2), ['--profile', process.platform === 'win32' ? 'fixture-devices' : 'devices']);
      if(process.platform === 'win32') {
        const configured = readFileSync(configuredHost, 'utf8');
        const encoded = configured.split('\n').find(line=>line.startsWith('config_json = '));
        assert.deepEqual(JSON.parse(JSON.parse(encoded.slice('config_json = '.length))), configuredContext);
        const devices = readFileSync(join(options.env.XDG_CONFIG_HOME,'rsiversi/application-profiles/fixture-devices/application.profile.toml'),'utf8');
        assert.match(devices,/host_profile = "fixture"/);
        assert.match(devices,/plugin = "rsi.application.devices"/);
      }
      return {status:0, stdout:JSON.stringify(args[2] === 'register' ? {id:'device'} : {revision:'1'}), stderr:''};
    });
    t.mock.method(cp, 'spawn', (program, args) => {
      assert.equal(program, 'embedder');
      assert.deepEqual(args.slice(0, 2), ['--profile', 'browser-fixture']);
      assert(!args.includes('--assets'));
      assert.equal(calls.length, process.platform === 'win32' ? 3 : 0, 'Windows registration completes before embedded ownership starts');
      const child = Object.assign(new EventEmitter(), {stdout:new PassThrough(), stderr:new PassThrough(),pid:4321,exitCode:null,signalCode:null});
      child.kill = () => { child.exitCode=0; child.emit('exit',0,null); };
      setImmediate(()=>child.stdout.write('{"event":"serving"}\n'));
      return child;
    });
    syncBuiltinESMExports();
    service = await startService({binary:'embedder', assets:report, report, embedded:true, registrationLabel:'embedded',
      async configure({config}) {
        const profile = await readFile(join(config, 'application-profiles/browser-fixture/application.profile.toml'), 'utf8');
        assert.match(profile, /plugin = "rsi.web.assets"/);
        assert.match(profile, /plugin = "fixture.browser.serve"/);
        configuredHost=join(config,'host-profiles/fixture/host.profile.toml');
        configuredSource=deepseekProfile('fixture-model',{context_window_tokens:128000,default_output_reserve_tokens:4096,max_output_reserve_tokens:16384});
        configuredContext={user_instruction_file:join(config,'AGENTS.md'),user_agent_roots:[join(config,'agents')],user_skill_roots:[join(config,'skills')]};
        await writeFile(configuredHost,configuredSource);
      }});
    const configured=await readFile(configuredHost,'utf8');
    assert(configured.startsWith(configuredSource),'the complete configured provider profile is retained');
    if(process.platform==='win32') {
      assert.match(configured,/target = 'rsi-agent-workspace-context'/);
      const encoded=configured.split('\n').find(line=>line.startsWith('config_json = '));
      assert.deepEqual(JSON.parse(JSON.parse(encoded.slice('config_json = '.length))),configuredContext,'whole-profile replacement cannot remove personal-context isolation');
    }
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
      configure(value) { config=value.config; }});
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
  try {
    const binary = join(directory, "fixture");
    t.mock.method(cp, 'spawnSync', (program, args, options) => {
      if (program === binary) {
        assert.deepEqual(args, ['host', 'status']);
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
    await assert.rejects(startService({ binary, assets: directory, report: directory }), error => {
      assert(error instanceof AggregateError);
      assert(error.cause instanceof SyntaxError, "original invalid readiness reply must remain inspectable");
      assert.equal(error.errors[0], error.cause);
      assert(error.errors[1] instanceof AggregateError);
      assert.match(String(error.errors[1].errors[0]), /Service cleanup failed.*SIGKILL/);
      return true;
    });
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
    await assert.rejects(startService({binary:'fixture',assets:report,report,localWeb:true,foregroundHost:true}),
      /fixture foreground Host exited during startup/);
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
        assert.deepEqual(args, ['host', 'status']);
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
    assert.deepEqual(commands, [['host', 'status']]);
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
    goto: async origin => actions.push(['goto', origin]),
    locator: selector => ({
      waitFor: async () => actions.push(['visible', selector]),
      fill: async value => actions.push(['fill', selector, value]),
      click: async () => actions.push(['click', selector]),
    }),
    waitForURL: async predicate => {
      assert.equal(predicate(new URL('https://127.0.0.1:8443/document/')), true);
      actions.push(['url', '/document/']);
    },
    url: () => 'https://127.0.0.1:8443/document/',
    waitForFunction: async () => actions.push(['mounted']),
    evaluate: async () => '',
  };
  await connectWithDeviceReceipt(page, 'https://127.0.0.1:8443', { id: 'device', token: 'secret' });
  assert.deepEqual(actions.map(row => row[0]), ['goto', 'visible', 'fill', 'click', 'url', 'mounted']);
});

test('live Fact admission stops metadata scanning before materializing oversized history', async () => {
  const {DatabaseSync} = await import('node:sqlite');
  const {readFactEvidence} = await import('./fact-evidence.mjs');
  const database = new DatabaseSync(':memory:');
  let visited = 0;
  database.function('observe', value => { visited++; return value; });
  database.exec('CREATE TABLE durable(session_id TEXT, seq INTEGER, body TEXT, PRIMARY KEY(session_id,seq)); CREATE TABLE frames(session_id TEXT, seq INTEGER, fact_frame BLOB, logical_bytes INTEGER); CREATE TABLE agent_controls(session_id TEXT, seq INTEGER, control_json TEXT, PRIMARY KEY(session_id,seq)); CREATE VIEW facts AS SELECT session_id,seq,observe(body) AS fact_json, fact_frame,logical_bytes,CASE WHEN session_id=\'claim\' THEN 4 END AS acceptance_control_seq FROM durable LEFT JOIN frames USING(session_id,seq);');
  const insert = database.prepare('INSERT INTO durable VALUES(?,?,?)');
  try {
    insert.run('accepted',2,JSON.stringify({seq:2,text:'中文'})); insert.run('accepted',1,JSON.stringify({seq:1}));
    const {facts,selection} = readFactEvidence(database,'accepted');
    assert.deepEqual(facts.map(fact=>fact.seq),[1,2]);
    assert.equal(selection.bytes,Buffer.byteLength(JSON.stringify(facts[0]))+Buffer.byteLength(JSON.stringify(facts[1])));
    const {zstdCompressSync}=await import('node:zlib');
    const framed=JSON.stringify({seq:1,text:'会话记录'.repeat(256)});
    insert.run('framed',1,'{}');
    database.prepare('INSERT INTO frames VALUES(?,?,?,?)').run('framed',1,zstdCompressSync(framed),Buffer.byteLength(framed));
    assert.deepEqual(readFactEvidence(database,'framed').facts,[JSON.parse(framed)]);
    database.exec("UPDATE frames SET logical_bytes=16777217");
    assert.throws(()=>readFactEvidence(database,'framed'),/bounded Fact selection/);
    const reference={type:'input_message_claimed',seq:8,accepted_control_seq:4};
    const message={message_id:'original',source:{type:'continuation',source:{round:1}},content:[{type:'text',text:'Reminder'}]};
    insert.run('claim',8,JSON.stringify(reference));
    assert.throws(()=>readFactEvidence(database,'claim'),/claim acceptance differs/);
    database.prepare('INSERT INTO agent_controls VALUES(?,?,?)').run('claim',4,JSON.stringify({type:'message_accepted',seq:4,message}));
    assert.deepEqual(readFactEvidence(database,'claim').facts,[{type:'input_message_claimed',seq:8,source:{...message.source,message_id:'original'},content:message.content}]);
    for(let seq=1;seq<=1000;seq++)insert.run('too-many',seq,'not JSON');
    visited=0;
    assert.throws(()=>readFactEvidence(database,'too-many'),/bounded Fact selection/);
    assert.equal(visited,513,'row bound rejects before JSON parsing or visiting the remaining history');
    insert.run('too-large',1,'x'.repeat(16*1024*1024+1)); insert.run('too-large',2,'not JSON');
    visited=0;
    assert.throws(()=>readFactEvidence(database,'too-large'),/bounded Fact selection/);
    assert.equal(visited,1,'byte overflow stops before the next metadata row');
    assert.throws(()=>readFactEvidence(database,'missing'),/no Facts/);
  } finally {database.close();}
});
