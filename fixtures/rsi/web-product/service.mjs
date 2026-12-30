import {fixtureCalls, verifySettled} from './fixture-tools.mjs';
import {png} from './png.mjs';
import { cleanupAll } from './cleanup.mjs';
import { liveProxyEnvironment } from './live-limits.mjs';
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import http from "node:http";
import net from "node:net";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import { createInterface } from "node:readline";
import { mkdtemp, mkdir, readFile, writeFile, rm, stat } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, dirname, basename } from "node:path";
import { setTimeout as pause } from "node:timers/promises";

export function fixtureReply(prompt) {
  return `Reviewed: ${prompt}\n\nThe workspace keeps this conversation separate from the other pane.\n\n<script>window.untrustedExecuted = true</script>`;
}

// Playwright's waitForFunction polls synchronously; do not pass async predicates.
export async function waitUntil(probe, label, ms = 30_000, interval = 25) {
  const expires = Date.now() + ms;
  while (Date.now() < expires) { if (await probe()) return; await pause(interval); }
  throw new Error(`${label} timeout`);
}

export function boundedRun(binary, args, options = {}) {
  const result = spawnSync(binary, args, { timeout: 300_000, maxBuffer: 2 * 1024 * 1024, ...options });
  assert.equal(result.status, 0, result.error?.message ??
    `Process exited with status ${result.status}: ${(result.stderr?.toString() || result.stdout?.toString() || 'no diagnostic').slice(-4096)}`);
  return result;
}
export async function deadline(promise, label, ms = 30_000) {
  let timer;
  try { return await Promise.race([promise, new Promise((_, reject) => { timer = setTimeout(() => reject(new Error(`${label} timeout`)), ms); })]); }
  finally { clearTimeout(timer); }
}
function text(content) {
  if (typeof content === "string") return content;
  if (Array.isArray(content)) return content.map(part => part.text ?? "").join("\n");
  return "";
}
export const fixtureUsage = { prompt_tokens: 20, completion_tokens: 30, prompt_tokens_details: {cached_tokens:0} };
export const reviewedToolReply = "The tool result has been reviewed. The conversation can continue.";

function sse(delta, finish = "stop") {
  return `data: ${JSON.stringify({ choices: [{ delta: { role: "assistant", ...delta }, finish_reason: null }] })}\n\ndata: ${JSON.stringify({ choices: [{ delta: {}, finish_reason: finish }], usage: fixtureUsage })}\n\ndata: [DONE]\n\n`;
}
async function startProvider(onRequest, scriptedTurn) {
  const requests = [];
  const sockets = new Set();
  const imageRequests = [];
  const held = new Map();
  let pending;
  const server = http.createServer(async (request, response) => {
    try {
      if (request.method === "GET" && ["/diagram.png","/missing.png"].includes(request.url)) {
        imageRequests.push({path:request.url,referer:request.headers.referer ?? null});
        if (request.url === "/missing.png") response.writeHead(404).end();
        else response.writeHead(200,{"content-type":"image/png","cache-control":"no-store"}).end(png(240,100,[52,132,165,255]));
        return;
      }
      if (request.method !== "POST" || request.url !== "/v1/chat/completions") { response.writeHead(404).end(); return; }
      const chunks = []; let length = 0;
      for await (const chunk of request) { length += chunk.length; if (length > 4 * 1024 * 1024) { response.writeHead(413).end(); return; } chunks.push(chunk); }
      const body = JSON.parse(Buffer.concat(chunks).toString());
      if (requests.length === 512) { response.writeHead(429).end(); return; }
      const messages = body.messages ?? [];
      const previousReply = messages.findLastIndex(message => message.role === "assistant" && !message.tool_calls?.length);
      // Failed responses may leave multiple user inputs after the last complete reply.
      const seed = scriptedTurn?.seed;
      const scripted = seed ? messages.findLastIndex((message, index) =>
        index > previousReply && message.role === "user" && text(message.content) === seed) : -1;
      const input = scripted >= 0 ? scripted
        : messages.findIndex((message, index) => index > previousReply && message.role === "user");
      const prompt = text(messages[input]?.content).slice(0, 2048);
      let completedTool = false;
      for (let i = input + 1; i < messages.length && !completedTool; ++i) completedTool = messages[i].role === "tool";
      const images = (Array.isArray(messages[input]?.content) ? messages[input].content : []).filter(part => part.type === "image_url").map(part => {
        assert.match(part.image_url.url, /^data:image\/png;base64,/);
        const bytes = Buffer.from(part.image_url.url.split(",")[1], "base64");
        assert.equal(bytes.subarray(1, 4).toString(), "PNG");
        return { sha256: createHash("sha256").update(bytes).digest("hex"), width: bytes.readUInt32BE(16), height: bytes.readUInt32BE(20) };
      });
      const turn = { prompt, completedTool, model: body.model, reasoning_effort: body.reasoning_effort ?? null, images };
      requests.push(turn);
      if (onRequest) await onRequest(body, turn);
      if (prompt.includes("FIXTURE_QUOTA_FAILURE")) {
        response.writeHead(402,{"content-type":"application/json"});
        response.end(JSON.stringify({error:{message:"Synthetic provider quota failure"}}));
        return;
      }
      const script = scriptedTurn?.seed === prompt && scriptedTurn.tool;
      if (script && completedTool) {
        verifySettled(pending, messages.slice(input + 1).filter(m => m.role === 'tool'));
        scriptedTurn.onToolResult?.();
      }
      const emit = calls => response.end(sse({tool_calls:calls.map(({id, name, input}, index) => ({
        index, id, type:"function", function:{name, arguments:JSON.stringify(input)},
      }))}, "tool_calls"));
      const route = spec => fixtureCalls(body.tools.map(t => t.function), spec, 'web-tool-' + requests.length);
      response.writeHead(200, { "content-type": "text/event-stream" });
      if (scriptedTurn?.review && body.tools?.some(tool => tool.function.name === "verdict")) {
        const verdicts = scriptedTurn.review(messages.map(message => text(message.content)));
        if (verdicts) emit([{id:"review-" + requests.length,name:"verdict",input:{verdicts}}]);
        else response.end(sse({content:"Unable to decide."}));
        return;
      }
      const matchedChild = scriptedTurn?.children?.find(item => prompt.includes(item.prompt));
      if (matchedChild) {
        response.end(sse({content:await matchedChild.answer}));
        return;
      }
      if (scriptedTurn?.children && prompt.startsWith("Subagent activation completed")) {
        response.end(sse({content:fixtureReply("auxiliary")}));
        return;
      }
      if (prompt.includes("SETTLEMENT_OUTPUT_LIMIT") || prompt.includes("UI Goal hold") || (prompt.includes("observe background job") && completedTool)) {
        const truncated = prompt.includes("SETTLEMENT_OUTPUT_LIMIT");
        response.write(`data: ${JSON.stringify({ choices: [{ delta: { role: "assistant", content: truncated ? "流式预览 🦀 · first boundary\n" : "Waiting for fixture release." }, finish_reason: null }] })}\n\n`);
        const id = requests.length;
        const finish = () => response.end(sse({ content: truncated ? "保留的部分输出 · final boundary" : "Fixture released the model stream." }, truncated ? "length" : "stop"));
        held.set(id, { prompt, finish });
        const timer = setTimeout(finish, truncated ? 180_000 : 60_000);
        response.on("close", () => { clearTimeout(timer); held.delete(id); });
        return;
      }
      if (prompt.includes("hold this turn") && !completedTool) {
        response.write(`data: ${JSON.stringify({ choices: [{ delta: { role: "assistant", content: "Waiting for cancellation." }, finish_reason: null }] })}\n\n`);
        const timer = setTimeout(() => response.end(sse({ content: "Wait deadline reached." })), 60_000);
        response.on("close", () => clearTimeout(timer)); return;
      }
      if (prompt.includes("long streamed reply")) {
        for (let index=0;index<180;index++) response.write(`data: ${JSON.stringify({choices:[{delta:{role:"assistant",content:`segment ${index}\n`},finish_reason:null}]})}\n\n`);
        response.end(sse({content:"Stream complete."})); return;
      }
      if (prompt.includes("Markdown example")) {
        const origin = `http://127.0.0.1:${server.address().port}`;
        response.end(sse({ content: "## Review notes\n\nThe **Unicode 界** result has `literal <code>` and [documentation](https://example.com/docs).\n\n- Preserve source\n- Keep output bounded\n\n```sh\nprintf 'hello'\n```\n\n<script>window.markdownExecuted = true</script>\n\n" + `![Remote alt text](${origin}/diagram.png)\n\n![Missing preview](${origin}/missing.png)` + "\n\n[Unsafe link](javascript:alert%281%29)" })); return;
      }
      if (messages.some(message => message.role === "system" && text(message.content).includes("MARKDOWN-REVIEWER-V"))) {
        response.end(sse({content:"Custom reviewer completed its isolated task."})); return;
      }
      if (prompt.includes("Review the shared task board")) {
        const count = messages.slice(input + 1).filter(item => item.role === "tool").length;
        const updates = [
          ["claim", 1, 1], ["claim", 2, 1], ["complete", 2, 2],
        ];
        const calls = count === 0
          ? Array.from({length:11}, (_,i) => ["team_task_create", {
            subject:["Verify the release checklist", "Check translations", "Review keyboard navigation"][i] ?? "Review sample " + (i+1),
            description:i === 2 ? "Check <details> as text.\n" + "界".repeat(180) : "Report the observed result.",
            ...(i === 2 ? {blocked_by:[1]} : {}),
          }])
          : count === 11 ? updates.map(([action,task_id,expected_revision]) =>
            ["team_task_update", {action, task_id, expected_revision}]) : [];
        if (calls.length) {
          emit(route({calls:calls.map(([name,input]) => ({name,input}))}));
          return;
        }
      }
      let name; let argumentsValue;
      // Forked child prompts retain the parent marker; match their exact task first.
      if (!completedTool && script) {
        pending = route(script);
        scriptedTurn.onToolCall?.(pending);
        emit(pending);
        return;
      } else if (!completedTool && prompt.includes("PTC_FIXTURE_")) {
        name = "run_code";
        argumentsValue = prompt.includes("CANCEL")
          ? {description:"Wait for cancellation", code:"await tools.read({path:'ptc.txt'}); await new Promise(()=>{})"}
          : {description:"Count the input lines", code:"const data = await tools.read({path:'ptc.txt'}); const rows: number = data.value.total_lines; ({total: rows * 21})"};
      } else if (!completedTool && prompt.includes("delegate to Markdown reviewer")) {
        name="subagent"; argumentsValue={role:"reviewer",task_name:`reviewer-${requests.length}`,message:"Review the isolated sample and return a concise finding."};
      } else if (!completedTool && prompt.includes("start an external delegation")) {
        name = "external_agent"; argumentsValue = { operation: "start", endpoint: "sdk-agent" };
      } else if (!completedTool && prompt.includes("record a typed addon result")) {
        name = "fixture_echo"; argumentsValue = { message: "中文 · typed result <script>literal</script>" };
      } else if (!completedTool && prompt === "Present the handoff files.") {
        name = "present";
        argumentsValue = {files:[
          {path:"Documents/笔记 1.txt",description:"Handoff notes"},
          {path:"Documents/chart.svg",description:"Review diagram"},
          ...(process.platform === "win32" ? [] : [{path_hex:"ff2f706c6f742e737667",description:"Byte-path diagram"}]),
        ]};
      } else if (!completedTool && prompt === "Schedule the weekly review fixture.") {
        name = "schedule_create"; argumentsValue = {prompt:"Review the weekly activity", rule:{kind:"every",interval_ms:604800000}};
      } else if (!completedTool && prompt === "Schedule the interrupted delivery fixture.") {
        name = "schedule_create"; argumentsValue = {prompt:"Please hold this turn for the restart fixture.",rule:{kind:"after",delay_ms:1500}};
      } else if (prompt === "Request the unavailable tool.") {
        name = "unavailable_fixture_tool"; argumentsValue = {};
      } else if (!completedTool && prompt === "Please record a PowerShell file edit") {
        name = "pwsh";
        argumentsValue = {command: 'Set-Content -LiteralPath card.txt -Value "after · 界`n" -Encoding utf8NoBOM -NoNewline'};
      } else if (!completedTool && prompt.includes("record an inline patch")) {
        name = "apply_patch"; argumentsValue = { patch: "*** Begin Patch\n*** Update File: card.txt\n@@\n-before\n+after · 界\n*** End Patch\n" };
      } else if (!completedTool && prompt === "Observe the active command.") {
        name = process.platform === "win32" ? "pwsh" : "bash";
        const command = name === "pwsh"
          ? "Write-Output phase-one; while (-not (Test-Path -LiteralPath next-phase)) { Start-Sleep -Milliseconds 100 }; Write-Output phase-two"
          : "printf 'phase-one\\n'; while [ ! -f next-phase ]; do sleep 0.1; done; printf 'phase-two\\n'";
        argumentsValue = {command,description:"Check the build",foreground_wait_ms:90000,hard_execution_limit_ms:90000};
      } else if (!completedTool && prompt.includes("observe background job")) {
        name = process.platform === "win32" ? "pwsh" : "bash";
        const command = name === "pwsh"
          ? "Write-Output job-ready; while (-not (Test-Path -LiteralPath job-release)) { Start-Sleep -Milliseconds 100 }; Write-Output job-done"
          : "printf 'job-ready\\n'; while [ ! -f job-release ]; do sleep 0.1; done; printf 'job-done\\n'";
        argumentsValue = { command, run_in_background: true };
      } else if (!completedTool && prompt.includes("inspect a child task")) {
        name = "subagent"; argumentsValue = { task_name: "inspect-child", message: "Child inspector evidence" };
      } else if (!completedTool && prompt.includes("ask a question")) {
        name = "ask_user"; argumentsValue = { questions: [{ id: "color", prompt: "Which accent should the workspace use?", options: ["Teal", "Blue"] }, { id: "reason", prompt: "What matters for this change?", options: [] }] };
      } else if (!completedTool && prompt.includes("run the failing command")) {
        name = "bash"; argumentsValue = { command: "printf 'fixture stdout\\n'; printf '%16384s' '' | tr ' ' x; printf 'OUTPUT-NEXT\\000\\377\\n'; printf 'fixture stderr\\000\\377\\n' >&2; exit 7\n# <script>window.untrustedExecuted = true</script> " + "界".repeat(23_000) + " SOURCE-END" };
      }
      if (name) {
        const item = {name, input:argumentsValue};
        emit(name === 'unavailable_fixture_tool' || name === 'run_code'
          ? [{...item, id:'web-tool-' + requests.length}] : route(item));
      } else {
        response.end(sse({ content: completedTool ? reviewedToolReply : fixtureReply(prompt) }));
      }
    } catch (error) {
      if (error instanceof assert.AssertionError) console.error(error.message.slice(0, 200));
      if (!response.headersSent) response.writeHead(400);
      response.end();
    }
  });
  server.maxConnections = 32;
  server.requestTimeout = 10_000;
  server.on("connection", socket => { socket.setNoDelay(true); sockets.add(socket); socket.on("close", () => sockets.delete(socket)); });
  server.listen(0, "127.0.0.1"); await once(server, "listening");
  return { origin: `http://127.0.0.1:${server.address().port}`, requests, imageRequests,
    release(marker) {
      const matches = [...held.values()].filter(value => value.prompt.includes(marker));
      assert(matches.length > 0, `no held provider response for ${marker}`);
      for (const value of matches) value.finish();
    },
    async close() { const closed = new Promise(resolve => server.close(resolve)); for (const socket of sockets) socket.destroy(); await closed; } };
}

const ownerFile = env => join(env.XDG_STATE_HOME, 'rsiversi/session-host/owner.json');

export async function stopFixtureHost(binary, cwd, env) {
  try { await stat(ownerFile(env)); }
  catch (error) { if (error.code === 'ENOENT') return; throw error; }
  boundedRun(binary, ['host', 'stop'], {cwd, env, encoding:'utf8'});
}

export async function closeLaunchHome(binary, root, env) {
  let failure;
  try { await stopFixtureHost(binary, root, env); }
  catch (error) {
    failure = error;
    try { boundedRun(binary, ['host', 'stop', '--force'], {cwd:root, env, encoding:'utf8'}); }
    catch (force) { throw new AggregateError([error, force], 'Unable to stop fixture Host'); }
  }
  await rm(root, {recursive:true, force:true, maxRetries:10, retryDelay:100});
  if (failure) throw failure;
}

export async function launchHome(prefix) {
  const root = await mkdtemp(join(tmpdir(), prefix));
  const env = { PATH:process.env.PATH };
  try {
    for (const [key, leaf] of [
      ['HOME', 'home'],
      ['XDG_CONFIG_HOME', 'config'],
      ['XDG_DATA_HOME', 'data'],
      ['XDG_STATE_HOME', 'state'],
      ['XDG_CACHE_HOME', 'cache'],
      ['XDG_RUNTIME_DIR', 'run'],
    ]) {
      env[key] = join(root, leaf);
      await mkdir(env[key], { mode:0o700 });
    }
    env.RSI_PERSONAL_HOME = env.HOME;
    await mkdir(join(env.HOME, 'Documents'));
    return { root, env };
  } catch (error) {
    await rm(root, {recursive:true, force:true});
    throw error;
  }
}

export async function startService({ binary, assets, report, configure, registrationLabel, onRequest, scriptedTurn, deepseekKey, networkProxy, watchAssets = false, localWeb = false, developmentHttp = false, embedded = false, foregroundHost = false, defaultWorkspace = false, cleanHome = false }) {
  assert(!(embedded && watchAssets), "embedded fixture uses an explicit application Profile");
  const networkEnvironment = liveProxyEnvironment(networkProxy);
  const temporary = await mkdtemp(join(tmpdir(), "rsi-web-"));
  const provider = await startProvider(onRequest, scriptedTurn);
  let child; let stopped; let hostStarted = false;
  let hostProcess; let hostExit;
  let stderr = "";
  const inherited = Object.fromEntries(
    Object.entries(process.env).filter(([key]) =>
      process.platform === 'win32'
        ? /^(PATH|PATHEXT|SYSTEMROOT|SYSTEMDRIVE|WINDIR|COMSPEC|LANG|RUSTUP_HOME|CARGO_HOME)$/i.test(key)
        : ['PATH', 'LANG', 'RUSTUP_HOME', 'CARGO_HOME'].includes(key),
    ),
  );
  const env = { ...inherited, ...networkEnvironment, HOME: join(temporary, "home"), XDG_CONFIG_HOME: join(temporary, "config"), XDG_DATA_HOME: join(temporary, "data"), XDG_STATE_HOME: join(temporary, "state"), XDG_CACHE_HOME: join(temporary, "cache"), XDG_RUNTIME_DIR: join(temporary, "runtime"), DBUS_SESSION_BUS_ADDRESS: `unix:path=${temporary}/absent-session-bus`, RSI_OPENAI_COMPATIBLE_API_KEY: "isolated-fixture-secret" };
  env.RSI_PERSONAL_HOME = env.HOME;
  const documents = join(env.HOME, "Documents");
  const workspace = defaultWorkspace ? join(documents, "RSIversi", "default-workspace") : join(temporary, "workspace");
  if (process.platform === 'win32') {
    env.USERPROFILE = env.HOME;
    env.APPDATA = join(env.HOME, 'AppData', 'Roaming');
    env.LOCALAPPDATA = join(env.HOME, 'AppData', 'Local');
    env.TEMP = join(temporary, 'tmp');
    env.TMP = env.TEMP;
  }
  const run = (args, {input, timeout = 30_000} = {}) => {
    assert(Number.isSafeInteger(timeout) && timeout > 0 && timeout <= 600_000, 'bounded fixture command deadline');
    if (embedded) {
      assert.equal(args[0], "run", "embedder supports explicit Profile invocations");
      args = ["--profile", ...args.slice(1)];
    }
    return boundedRun(binary, args, { cwd: workspace, env, encoding: "utf8", timeout, input });
  };
  const registerBeforeStart = embedded && process.platform === 'win32';
  const deviceProfile = registerBeforeStart ? 'fixture-devices' : 'devices';
  const register = (label, {configuration = true} = {}) => {
    const receipt = JSON.parse(run(["run", deviceProfile, "register", label]).stdout);
    if (!configuration) return receipt;
    const grants = JSON.parse(run(["run", deviceProfile, "configuration", "list"]).stdout);
    run(["run", deviceProfile, "configuration", "grant", receipt.id, grants.revision]);
    return receipt;
  };
  let registration;
  const hostEnv = deepseekKey === undefined ? env : {...env, DEEPSEEK_API_KEY:deepseekKey};
  const owner = ownerFile(env);
  async function stopProcess(crashHost = false) {
    let failure;
    try { if (child && child.exitCode === null) {
      child.kill(watchAssets && process.platform !== 'win32' ? "SIGINT" : "SIGTERM");
      let result;
      try { result = await deadline(stopped, "service stop", 20_000); }
      catch { child.kill("SIGKILL"); await stopped; throw new Error("Service exceeded clean shutdown deadline"); }
      const [code, signal] = result;
      const forcedWindows = process.platform === 'win32' && signal === 'SIGTERM';
      await writeFile(join(report, 'service-process-shutdown.json'), JSON.stringify({platform:process.platform,code,signal,mode:forcedWindows?'windows-terminate-process':'graceful'}));
      if (!forcedWindows && (code !== 0 || signal !== null)) throw new Error(`Service cleanup failed: exit ${code}, signal ${signal}`);
    } } catch (error) { failure = error; }
    if (crashHost) {
      assert(hostStarted && hostProcess && hostProcess.exitCode === null && hostProcess.signalCode === null,
        'crash verification requires a running fixture-owned foreground Host');
      assert(hostProcess.kill('SIGKILL'), 'fixture Host must accept termination');
      const [code, signal] = await deadline(hostExit, 'fixture Host termination', 15_000);
      assert.equal(signal,'SIGKILL');
      await writeFile(join(report,'host-process-crash.json'), JSON.stringify({pid:hostProcess.pid,code,signal}));
      hostStarted = false;
    }
    if (hostStarted) {
      try {
        await stopFixtureHost(binary, workspace, env);
        hostStarted = false;
      }
      catch (error) {
        failure = failure ? new AggregateError([failure,error], "Fixture and Host cleanup failed") : error;
        try { run(["host", "stop", "--force"]); hostStarted = false; } catch { /* Retain its home authorities below. */ }
      }
    }
    if (hostProcess) {
      try { await deadline(hostExit, 'fixture foreground Host stop', 15_000); }
      catch (error) { hostProcess.kill(); await hostExit; failure ??= error; }
      hostProcess = undefined;
    }
    if (failure) throw failure;
  }
  async function close(afterStop) {
    let failed;
    try { await stopProcess(); await afterStop?.(); } catch (error) { failed = error; }
    await cleanupAll(
      () => { if (failed) throw failed; },
      () => provider.close(),
      () => hostStarted
        ? writeFile(join(report, "retained-host-home.txt"), `${temporary}\n`)
        : rm(temporary, { recursive: true, force: true }),
    );
  }
  try {
    const config = join(env.XDG_CONFIG_HOME, "rsiversi");
    if (process.platform === 'win32') {
      const script = await readFile(new URL('../windows-product-home.ps1', import.meta.url), 'utf8');
      boundedRun('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command', script],
        {env:{...env, RSI_FIXTURE_ROOT:temporary, RSI_FIXTURE_DIRECTORY:config}});
      await Promise.all([env.APPDATA, env.LOCALAPPDATA, env.TEMP].map(path => mkdir(path, {recursive:true})));
    }
    await mkdir(workspace, {recursive:true});
    if (!defaultWorkspace) await mkdir(documents, {recursive:true});
    if (!cleanHome) {
      const host = join(config, "host-profiles/fixture");
      await mkdir(host, { recursive: true });
      await writeFile(join(config, "rsi.toml"), "format = 1\n[service]\nkind = 'catalog'\nid = 'fixture'\n");
      await writeFile(join(config, "settings.json"), JSON.stringify({ "rsi.auxiliary-models": {generate_titles:false}, "rsi.agent": { default_model: { deployment: "fixture", model: "fixture-model" } } }));
      await writeFile(join(host, "host.profile.toml"), `format = 1\n[[steps]]\nkind = "plugin"\nid = "provider"\nplugin = "rsi.ai.provider.openai-compatible"\n[steps.config]\ndeployment = "fixture"\nendpoint = "${provider.origin}"\npath = "/v1/chat/completions"\nallow_image_input = true\ncredential = { owner = "rsi.ai.provider.openai-compatible", slot = "default" }\n[steps.config.language_models.fixture-model]\ncontext_window_tokens = 128000\ndefault_output_reserve_tokens = 4096\nmax_output_reserve_tokens = 16384\n[steps.config.reasoning_efforts.fixture-model]\nsupported = ["low", "high"]\ndefault = "low"\n`);
    }
    const localLauncher = watchAssets || localWeb;
    if (!localLauncher) {
      const application = join(config, "application-profiles/browser-fixture");
      await mkdir(application, {recursive:true});
      let assetStep = "";
      if (embedded) {
        let assetConfig = `directory = ${JSON.stringify(assets)}`;
        const receipt = await readFile(join(assets, "rsi-build.json"), "utf8").then(JSON.parse, () => null);
        if (receipt?.document?.files) {
          assetConfig += `, files = ${JSON.stringify(Object.keys(receipt.document.files))}`;
        }
        assetStep = `[[steps]]\nkind = "plugin"\nid = "assets"\nplugin = "rsi.web.assets"\nconfig = { ${assetConfig} }\n`;
      }
      const servePlugin = embedded ? "fixture.browser.serve" : "rsi.application.serve";
      await writeFile(join(application, "application.profile.toml"), `format = 1\n[[steps]]\nkind = "plugin"\nid = "service"\nplugin = "rsi.application.service"\nconfig = { host_profile = "fixture" }\n${assetStep}[[steps]]\nkind = "plugin"\nid = "http"\nplugin = "${servePlugin}"\n`);
    }
    await configure?.({ config, workspace, run, provider });
    if(registerBeforeStart) {
      const devices = join(config, 'application-profiles', deviceProfile);
      await mkdir(devices, {recursive:true});
      await writeFile(join(devices, 'application.profile.toml'), `format = 1\n[[steps]]\nkind = "plugin"\nid = "connection"\nplugin = "rsi.application.connection"\nconfig = { host_profile = "fixture" }\n[[steps]]\nkind = "plugin"\nid = "application"\nplugin = "rsi.application.devices"\n`);
      if(registrationLabel !== undefined) registration = register(registrationLabel);
    }
    let origin, launchUrl, argumentsValue;
    if (localLauncher) {
      argumentsValue = [...(watchAssets ? ["--watch"] : []), "web", "--port", "0", "--no-open", ...(watchAssets ? [] : ["--assets",assets])];
    } else {
      const certificate = join(temporary, "certificate.pem"), key = join(temporary, "key.pem");
      if (!developmentHttp) boundedRun("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost", "-keyout", key, "-out", certificate], {env});
      const reservation = net.createServer(); reservation.listen(0, "127.0.0.1"); await once(reservation, "listening");
      const address = `127.0.0.1:${reservation.address().port}`;
      origin = `${developmentHttp?'http':'https'}://${address}`;
      await new Promise(resolve => reservation.close(resolve));
      argumentsValue = [embedded ? "--profile" : "run", "browser-fixture", ...(embedded ? [] : ["--assets", assets]), "--bind", address, "--origin", origin, ...(developmentHttp ? ['--dev-http'] : ["--tls-certificate", certificate, "--tls-key", key])];
    }
    if (watchAssets) {
      const directory = dirname(assets), output = join(directory, "web-package");
      const inputs = ['standard.js','file-preview.js','ui-renderers.json'].map(name => `${basename(assets)}/${name}`);
      await writeFile(join(config, "rsi.toml"), `${await readFile(join(config, "rsi.toml"), "utf8")}\n[sources.web]\ndirectory = ${JSON.stringify(directory)}\ncommand = ${JSON.stringify([process.execPath, join(import.meta.dirname, "source-package.mjs"), assets, output])}\ninputs = ${JSON.stringify(inputs)}\noutput = "web-package/package.json"\n`);
    }
    const startProcess = async () => {
    hostStarted = !embedded;
    if (foregroundHost && !embedded) {
      hostProcess = spawn(binary, ['host', 'serve', '--profile', 'fixture'], {cwd:workspace,env:hostEnv,stdio:'ignore',windowsHide:true});
      hostExit = once(hostProcess, 'exit');
      try {
        await waitUntil(async () => {
          assert(hostProcess.exitCode === null && hostProcess.signalCode === null, 'fixture foreground Host exited during startup');
          try {
            return JSON.parse(await readFile(owner, 'utf8')).pid === hostProcess.pid;
          } catch (error) {
            if (error.code === 'ENOENT') return false;
            throw error;
          }
        }, 'fixture foreground Host readiness', 180_000);
      } catch (error) {
        hostProcess.kill();
        await hostExit;
        hostProcess = undefined;
        hostStarted = false;
        throw error;
      }
    }
    child = spawn(binary, argumentsValue, { cwd: workspace, env:hostProcess ? env : hostEnv, stdio: ["ignore", "pipe", "pipe"] });
    stopped = once(child, "exit");
    child.stderr.on("data", chunk => { stderr += chunk.toString(); if (stderr.length > 1024 * 1024) { stderr = stderr.slice(0, 1024 * 1024); child.kill("SIGTERM"); } });
    const lines = createInterface({ input: child.stdout });
    const [ready] = await deadline(Promise.race([once(lines, "line"), stopped.then(() => { throw new Error(`Service exited before readiness: ${stderr}`); })]), "service readiness", 210_000);
    if (localLauncher) {
      assert(ready.startsWith("rsi web: "));
      launchUrl = ready.slice("rsi web: ".length);
      origin = new URL(launchUrl).origin;
    } else assert.equal(JSON.parse(ready).event, "serving");
    };
    await startProcess();
    if(!registerBeforeStart && registrationLabel !== undefined) registration = register(registrationLabel);
    return { get origin() { return origin; }, get launchUrl() { return launchUrl; },
      developmentHttp: new URL(origin).protocol === 'http:', home:env.HOME, workspace, run, provider, close, register, registration, get pid() { return child.pid; },
      get foregroundPids() {
        return [hostProcess, child].filter(process => process && process.exitCode === null && process.signalCode === null)
          .map(process => process.pid);
      },
      waitForExit: () => deadline(stopped, 'foreground service exit', 20_000),
      probe(program, input, args = []) { return boundedRun(program, args, {cwd: workspace, env, encoding: 'utf8', input: JSON.stringify(input)}); },
      async restart(change, {crashHost = false} = {}) { await stopProcess(crashHost); await change?.(); await startProcess(); },
    };
  } catch (error) {
    try { await close(); }
    catch (cleanup) { throw new AggregateError([error, cleanup], "Service startup and cleanup failed", { cause: error }); }
    throw error;
  }
}
