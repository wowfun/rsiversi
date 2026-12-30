import assert from "node:assert/strict";
import test from "node:test";
import { appendAnsi } from "../src/primitives/ansi.ts";
import { createTerminalBlock, terminalPromptLabel } from "../src/primitives/terminal-block.ts";
import { createToolDisclosure, renderToolOutput } from "../src/features/conversation/tool-output.ts";

class MockText {
  constructor(data) {
    this.nodeType = 3;
    this.nodeValue = String(data);
    this.parentNode = null;
  }
  get textContent() { return this.nodeValue; }
  set textContent(v) { this.nodeValue = String(v); }
}

class MockElement {
  constructor(tag, doc) {
    this.nodeType = 1;
    this.tagName = tag.toUpperCase();
    this.ownerDocument = doc;
    this.parentNode = null;
    this.childNodes = [];
    this.className = "";
    this.hidden = false;
    this.open = false;
    this.dataset = {};
    this.attrs = new Map();
    this.listeners = new Map();
    this.classList = {
      add: (...names) => {
        const set = new Set(this.className.split(/\s+/).filter(Boolean));
        for (const n of names) set.add(n);
        this.className = [...set].join(" ");
      },
      toggle: (name, force) => {
        const set = new Set(this.className.split(/\s+/).filter(Boolean));
        const next = force ?? !set.has(name);
        if (next) set.add(name);
        else set.delete(name);
        this.className = [...set].join(" ");
      },
    };
    this.style = new Proxy({}, {
      set(_t, prop, value) {
        throw new Error(`CSP violation: inline style.${String(prop)} = ${String(value)}`);
      },
    });
  }
  get textContent() { return this.childNodes.map(c => c.textContent ?? "").join(""); }
  set textContent(val) {
    const text = String(val);
    for (const c of this.childNodes) c.parentNode = null;
    this.childNodes = text.length > 0 ? [new MockText(text)] : [];
    for (const c of this.childNodes) c.parentNode = this;
  }
  appendChild(node) {
    if (node.parentNode) node.remove?.();
    node.parentNode = this;
    this.childNodes.push(node);
    return node;
  }
  insertBefore(node, ref) {
    if (node.parentNode) node.remove?.();
    node.parentNode = this;
    if (!ref) {
      this.childNodes.push(node);
      return node;
    }
    const idx = this.childNodes.indexOf(ref);
    if (idx < 0) this.childNodes.push(node);
    else this.childNodes.splice(idx, 0, node);
    return node;
  }
  after(...nodes) {
    const siblings = this.parentNode.childNodes;
    const next = siblings[siblings.indexOf(this) + 1];
    for (const node of nodes) this.parentNode.insertBefore(node, next);
  }
  append(...nodes) {
    for (const node of nodes) {
      this.appendChild(typeof node === "string" ? new MockText(node) : node);
    }
  }
  replaceChildren(...nodes) {
    for (const child of this.childNodes) child.parentNode = null;
    this.childNodes = [];
    this.append(...nodes);
  }
  remove() {
    if (!this.parentNode) return;
    const idx = this.parentNode.childNodes.indexOf(this);
    if (idx >= 0) this.parentNode.childNodes.splice(idx, 1);
    this.parentNode = null;
  }
  setAttribute(name, value) {
    if (name === "style") throw new Error(`CSP violation: setAttribute("style", ${value})`);
    this.attrs.set(name, String(value));
  }
  getAttribute(name) { return this.attrs.get(name) ?? null; }
  focus() { this.ownerDocument.activeElement = this; }
  removeAttribute(name) { this.attrs.delete(name); }
  addEventListener(type, fn) {
    const list = this.listeners.get(type) ?? [];
    list.push(fn);
    this.listeners.set(type, list);
  }
  walk(out = []) {
    for (const child of this.childNodes) {
      if (child instanceof MockElement) {
        out.push(child);
        child.walk(out);
      }
    }
    return out;
  }
  find(pred) { return this.walk().find(pred) ?? null; }
}

function mockDoc() {
  const doc = {
    defaultView: null,
    createElement(tag) { return new MockElement(tag, doc); },
    createElementNS(_ns, tag) { return new MockElement(tag, doc); },
    createTextNode(text) { return new MockText(text); },
  };
  return doc;
}

test("ANSI line-local column replay handles CR, BS, CSI K, tabs, combining marks, and wide glyphs without inline styles", () => {
  const doc = mockDoc();
  const render = input => {
    const el = doc.createElement("pre");
    appendAnsi(el, input);
    return el;
  };

  // Carriage return without erase overwrites prefix only
  assert.equal(render("100%\rOK").textContent, "OK0%");
  // Trailing backspace moves cursor without erasing
  assert.equal(render("abc\b").textContent, "abc");
  // Progress spinner with CR + CSI 2K + SGR green
  const spinner = render("loading...\r\x1b[2K\x1b[32m✓ check-1\x1b[0m\ncheck-2\n");
  assert.equal(spinner.textContent, "✓ check-1\ncheck-2\n");
  const green = spinner.find(n => n.className.includes("rsi-term-ink-2"));
  assert.ok(green);
  assert.equal(green.textContent, "✓ check-1");

  // Cell-level SGR retention across backspace overwrite
  const partialColor = render("\x1b[31mbad\x1b[0m\b\b\bok");
  assert.equal(partialColor.textContent, "okd");
  const redTail = partialColor.find(n => n.className.includes("rsi-term-ink-1"));
  assert.ok(redTail);
  assert.equal(redTail.textContent, "d");

  // CSI 1K blanks from column 0 through cursor inclusive
  assert.equal(render("abcdef\b\b\b\x1b[1K!").textContent, "   !ef");

  // 8-column tab stops survive partial CR redraw
  assert.equal(render("a\tb\rc").textContent, "c       b");

  // Zero-width combining mark shares base cell
  assert.equal(render("e\u0301x\rZ").textContent, "Zx");

  // Wide CJK glyph clears partner cell when overwritten by single-width glyph
  assert.equal(render("中文\rA").textContent, "A 文");

  // CRLF line endings remain ordinary newlines
  assert.equal(render("first\r\nsecond").textContent, "first\nsecond");

  // Invisible-only escapes count as empty
  const term = createTerminalBlock(mockDoc(),{command:"test", stdout:"\x1b[0m\x1b]0;title\x07\r\x1b[2K"});
  assert.equal(term.element.find(n => n.dataset.terminalOutput === ""),null);
  assert.equal(term.element.find(n => n.className === "rsi-terminal-empty").textContent,"No output");
  term.update({stdout:"\x1b[32mok\x1b[0m"});
  assert.equal(term.element.find(n => n.dataset.terminalOutput === "").textContent,"ok");
  assert.equal(term.element.find(n => n.className === "rsi-terminal-empty"),null);
});

test("TerminalBlock and Bash tool disclosure omit zero exit badge and hydrate shell command", async () => {
  const doc = mockDoc();
  assert.equal(terminalPromptLabel("/home/user", "/home/user"), "~");
  assert.equal(terminalPromptLabel("/work/default-workspace/", "/home/user"), "default-workspace");
  assert.equal(terminalPromptLabel(undefined), "$");

  const clean = createTerminalBlock(doc, {
    command: "printf 'ok\\n'",
    copy: async () => {},
    cwd: "/work/default-workspace",
    stdout: "ok\n",
  });
  assert.equal(clean.element.dataset.terminal, "");
  assert.equal(clean.element.find(n => n.className === "rsi-terminal-cwd")?.textContent, "default-workspace");
  assert.ok(clean.element.find(n => n.className === "rsi-terminal-copy"));

  const intent = Promise.withResolvers();
  const disclosure = createToolDisclosure(
    doc,
    {
      id: "tool-bash-1",
      role: "tool",
      toolName: "bash",
      effectId: "check",
      intentSeq: 4,
      toolResult: {
        value: {
          exit_code: 0,
          stdout: { text: "progress\r\x1b[2Kcheck-1\ncheck-2\n", truncated: false },
          stderr: { text: "", truncated: false },
        },
      },
      text: "",
    },
    {getCwd: () => "/work/default-workspace", view:{recordedFact(seq) {
      assert.equal(seq, 4);
      return intent.promise;
    }}},
  );
  // Summary starts with capitalized "Bash" and NO "Exit code 0" badge
  const summary = disclosure.element.childNodes[0];
  assert.equal(summary.textContent, "Bash");
  assert.equal(disclosure.element.find(n => n.className.includes("rsi-exit-code")), null);

  disclosure.element.open = true;
  disclosure.setMounted(true);
  intent.resolve({seq:4,type:"tool_intent",effect_id:"check",arguments:{command:"printf 'check-1\\ncheck-2\\n'"}});
  await intent.promise;

  assert.match(summary.textContent, /Bash.*printf 'check-1\\ncheck-2\\n'/);
  const term = disclosure.element.find(n => n.dataset.terminal === "");
  assert.ok(term);
  assert.equal(term.find(n => n.className === "rsi-terminal-command")?.textContent, "printf 'check-1\\ncheck-2\\n'");
  assert.equal(term.find(n => n.className.includes("rsi-terminal-stream"))?.textContent, "check-1\ncheck-2");
});

test("local and recorded shell commands share one isolated nonblank line and keep the complete command", async () => {
  const command = "\t\r\n \n\u00a0printf 'שלום' \r\n  exit 3\n";
  const toolResult = {value:{exit_code:3,stdout:{text:"שלום"},stderr:{text:""}}};
  for (const [toolName,toolMeta] of [["pwsh",{command}],["bash",undefined]]) {
    const row = createToolDisclosure(mockDoc(), {
      id:"shell",role:"tool",toolName,toolMeta,toolResult,intentSeq:4,effectId:"run",text:"",
    }, {view:{recordedFact:toolMeta ? assert.fail : async seq =>
      ({seq,type:"tool_intent",effect_id:"run",arguments:{command}})}});
    const summary = row.element.childNodes[0];
    const label = () => summary.find(n => n.className === "rsi-process-summary");
    assert.equal(!!label(), !!toolMeta);
    for (let n = 0; n < 2; n++) {
      row.element.open = true;
      row.setMounted(true);
      await Promise.resolve();
      assert.equal(label().tagName, "BDI");
      assert.equal(label().title, "printf 'שלום'");
      assert.equal(label().textContent, label().title);
      assert.equal(summary.textContent, (toolMeta ? "PowerShell" : "Bash") + "printf 'שלום'Exit code 3");
      const lines = row.element.walk().filter(n => n.className === "rsi-terminal-command");
      assert.equal(lines.map(n => n.textContent).join("\n") + "\n", command);
      row.setMounted(false);
    }
  }
});

test("foreground TypeScript shows the returned value without process metadata", () => {
  const doc = mockDoc();
  const render = (value, is_error = false) => renderToolOutput(doc, {
    toolName:"run_code", text:"",
    toolResult:{value, content:[], is_error, enforcement:[{workspace:"/work/private"}]},
  }).textContent;
  for (const result of [null, false, 42, "word", {value:{total:42}}]) {
    assert.equal(render(result), JSON.stringify(result, null, 2));
  }
  assert.equal(render({error:"fixture failure"}, true), "fixture failure");
});

test("command details distinguish missing status from explicit null exit and background promotion", () => {
  const doc = mockDoc();
  const row = value => createToolDisclosure(doc, {
    id:"cmd",role:"tool",toolName:"bash",text:"",toolMeta:{description:"Check types",command:"cargo check"},
    toolResult:{value,content:[]},
  }).element;
  for (const status of [{}, {status:"promoted",job_id:"job",exit_code:null}, {exit_code:0}, {spill:{},exit_code:null}]) {
    assert.equal(row(status).find(n => n.className === "rsi-exit-code"),null);
  }
  for (const [status,label] of [[{exit_code:null},"No exit code"],[{exit_code:null,signal:9},"Signal 9"],[{exit_code:2},"Exit code 2"]]) {
    const result = row(status);
    assert.equal(result.find(n => n.className === "rsi-exit-code").textContent,label);
    assert.match(result.textContent,/Check types/);
    assert.doesNotMatch(result.textContent,/cargo check/);
  }
  const disclosure = createToolDisclosure(doc,{
    id:"failed",role:"tool",toolName:"bash",text:"",
    toolResult:{value:{stdout:{text:"ready"},stderr:{text:"failed"},exit_code:2}},
  });
  disclosure.element.open = true;
  disclosure.setMounted(true);
  assert.equal(disclosure.element.textContent.match(/Exit code 2/g)?.length,1);
  assert.equal(disclosure.element.find(n => n.className === "rsi-terminal-dot").dataset.state,"error");
});

test("terminal folds the middle after ANSI replay and preserves complete output on demand", () => {
  const doc = mockDoc();
  const lines = Array.from({length:18},(_,i)=> "line-" + i);
  const terminal = createTerminalBlock(doc,{command:"test",stdout:"\x1b[32m" + lines.join("\n") + "\x1b[0m\n"});
  const output = terminal.element.find(n => n.className === "rsi-terminal-output");
  const stream = output.find(n => n.tagName === "PRE");
  assert.equal(stream.childNodes[0].textContent,lines.slice(0,8).join("\n"));
  assert.equal(stream.childNodes.at(-1).textContent,lines.slice(-8).join("\n"));
  assert(stream.childNodes.at(-1).className.includes("rsi-term-ink-2"));
  output.find(n=>n.className === "rsi-terminal-more").onclick();
  assert.equal(output.textContent,lines.join("\n"));
  assert.equal(doc.activeElement,output);
});

test("jobs preserve every sampled line and retain the unchanged channel on opposite-stream writes", () => {
  const doc = mockDoc();
  const stdout = Array.from({length:21},(_,i) => "line-" + i).join("\n");
  const job = createTerminalBlock(doc, {command:"tail", jobPreview:true, stdout, running:true});
  const output = job.element.find(n => n.className === "rsi-terminal-output");
  assert.equal(output.textContent,stdout);
  const first = output.childNodes[0];
  job.update({stdout,stderr:"warning"});
  const second = output.childNodes[1];
  assert.equal(output.childNodes[0],first);
  assert.equal(second.textContent,"warning");
  job.update({stdout:"\x1b]0;partial", stderr:"warning"});
  assert.deepEqual(output.childNodes,[second]);
  job.update({stdout:"again",running:false});
  assert.equal(output.childNodes[0].textContent,"again");
  assert.equal(output.childNodes[1],second);
  job.update({stdout:"again",stderr:"warning"});
  assert.equal(output.childNodes[1],second);
  job.update({stdout:"",stderr:""});
  assert.equal(output.parentNode,null);
  assert.equal(job.element.find(n=>n.className === "rsi-terminal-empty").textContent,"No output");
});

test("terminal copy keeps the raw completed output or the job command", async () => {
  const doc = mockDoc();
  const writes = [];
  const copy = async text => { writes.push(text); };
  const command = "do work";
  const stdout = "\x1b[33mnote\x1b[0m\n";
  const stderr = "error";
  for (const jobPreview of [false,true]) {
    const terminal = createTerminalBlock(doc,{command,stdout,stderr,jobPreview,copy});
    await terminal.element.find(n=>n.className === "rsi-terminal-copy").listeners.get("click")[0]();
    terminal.dispose();
  }
  assert.deepEqual(writes,[stdout+"\n"+stderr,command]);
});

test("terminal copy waits for the writer, rejects duplicate clicks and releases late feedback", async ctx => {
  ctx.mock.timers.enable({apis:["setTimeout"]});
  const doc = mockDoc();
  const writes = [];
  const copy = () => {
    const write = Promise.withResolvers();
    writes.push(write);
    return write.promise;
  };
  const terminal = createTerminalBlock(doc,{command:"test",stdout:"answer",copy});
  const button = terminal.element.find(n=>n.className === "rsi-terminal-copy");
  button.isConnected = true;
  const click = button.listeners.get("click")[0];
  const first = click();
  await click();
  assert.equal(writes.length,1);
  assert.equal(button.textContent,"Copy");
  writes[0].reject(new Error("denied"));
  await first;
  assert.equal(button.textContent,"Copy failed");
  const retry = click();
  assert.equal(button.textContent,"Copy");
  writes[1].resolve();
  await retry;
  assert.equal(button.textContent,"Copied");
  ctx.mock.timers.tick(1000);
  assert.equal(button.textContent,"Copy");
  const last = click();
  terminal.dispose();
  writes[2].resolve();
  await last;
  assert.equal(button.textContent,"Copy");
});

test("agent count excludes the recorded root and does not assume an unmarked first row is the root", () => {
  const create = agents => createToolDisclosure(mockDoc(),{
    id:"tree",role:"tool",text:"",toolName:"list_agents",toolResult:{value:{agents},content:[]},
  }).element;
  const records = [{task_name:"check",parent_session_id:"s"},{task_name:"write",parent_session_id:"s"}];
  assert.match(create(records).textContent,/2 agents/);
  assert.match(create([...records,{session_id:"s",parent_session_id:null,task_name:null}]).textContent,/2 agents/);
});

test("coordinator details load source on demand and discard it when closed", async () => {
  const doc = mockDoc();
  let reads = 0;
  const row = createToolDisclosure(doc, {
    id:"request", role:"tool",toolName:"run_code", intentSeq:8, effectId:"run", text:"",
    toolMeta:{description:"Read both files"},toolResult:{value:42},
  }, {sourceTitle:"Source and result",view:{async recordedFact(seq) {
    reads++;
    return {seq,type:"tool_intent",effect_id:"run",arguments:{code:"return 42"}};
  }}});
  row.setMounted(true);
  assert.equal(row.element.textContent,"Source and result");
  assert.equal(row.element.childNodes.length,1,"a closed Tool only needs its summary");
  const summary = row.element.childNodes[0];
  assert.equal(reads,0);
  row.element.open = true;
  row.element.ontoggle();
  await Promise.resolve();
  assert.equal(reads,1);
  assert.equal(row.element.find(n=>n.className === "rsi-program-source").textContent,"return 42");
  row.element.open = false;
  row.element.ontoggle();
  assert.equal(row.element.textContent,"Source and result");
  assert.equal(row.element.childNodes.length,1);
  assert.equal(row.element.childNodes[0],summary);
});

test("a tool disclosure ignores a recorded intent for another effect", async () => {
  const row = createToolDisclosure(mockDoc(), {
    id:"request",role:"tool",toolName:"run_code",intentSeq:8,effectId:"run",text:"",
  }, {view:{recordedFact: async seq =>
    ({seq,type:"tool_intent",effect_id:"other",arguments:{code:"return 99"}})}});
  row.element.open = true;
  row.setMounted(true);
  await Promise.resolve();
  assert.equal(row.element.find(n=>n.className === "rsi-program-source"),null);
});

test("a nested program reports its failure on the group while a standalone row owns its label", () => {
  const entry = {
    id:"request", role:"tool", toolName:"run_code", intentSeq:8, text:"",
    isError:true, toolResult:{value:{error:"invalid syntax"},is_error:true},
  };
  const options = {view:{recordedFact:assert.fail}};
  assert.match(createToolDisclosure(mockDoc(),entry,options).element.textContent,/Failed/);
  assert.equal(createToolDisclosure(mockDoc(),entry,{...options,sourceTitle:"Source and result"}).element.textContent,"Source and result");
});

test("document links point to recorded inputs and skill rows use their captured name", () => {
  const doc = mockDoc();
  const opened = [];
  const row = (toolName,path) => createToolDisclosure(doc,{
    id:"call",role:"tool",toolName, text:"", toolMeta:{path},
    toolResult:{value:{path:"temporary/output.pdf"}},
  }, {files:{root:"/repo",open:path=>opened.push(path)}}).element;
  for (const name of ["document_render","document_convert","document_recalculate"]) {
    const link = row(name,"/repo/notes.odt").find(n=>n.dataset.action==="open-tool-file");
    assert.equal(link.textContent,"notes.odt");
    link.onclick({preventDefault(){},stopPropagation(){}});
  }
  assert.deepEqual(opened,["notes.odt","notes.odt","notes.odt"]);
  assert.equal(row("document_convert","/other/file").find(n=>n.dataset.action==="open-tool-file"),null);
  const skill = createToolDisclosure(doc, {id:"call",role:"tool",toolName:"skill",text:"",
    toolMeta:{description:"Test documents"},toolResult:{content:[{type:"text",text:"Inspect output and stop."}]},
  });
  assert.match(skill.element.textContent,/Use skill.*Test documents/);
  skill.element.open = true;
  skill.setMounted(true);
  assert.match(skill.element.textContent,/Inspect output and stop\./);
});

test("a present row opens the workspace path and preserves its recorded description", () => {
  const doc = mockDoc();
  let opened;
  const declaration = {version:1,files:[{path_hex:"612e6d64",description:"Handoff"}]};
  const row = createToolDisclosure(doc, {id:"call",role:"tool",toolName:"present",text:"",
    toolResult:{value:{presented:declaration}},
  },{files:{root:"/repo",open:path=>opened=path}});
  assert.match(row.element.textContent,/Present files.*a\.md/);
  row.element.open = true;
  row.setMounted(true);
  assert.match(row.element.textContent,/Handoff/);
  row.element.find(n=>n.dataset.action==="open-tool-file").onclick();
  assert.equal(opened,"a.md");
});
