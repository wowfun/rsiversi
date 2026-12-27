import assert from "node:assert/strict";
import test from "node:test";
import { appendAnsi, hasVisibleAnsiOutput } from "../src/primitives/ansi.ts";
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
  assert.equal(hasVisibleAnsiOutput("\x1b[0m\x1b]0;title\x07\r\x1b[2K"), false);
  assert.equal(hasVisibleAnsiOutput("\x1b[32mok\x1b[0m"), true);
});

test("TerminalBlock and Bash tool disclosure omit zero exit badge and hydrate shell command", async () => {
  const doc = mockDoc();
  assert.equal(terminalPromptLabel("/home/user", "/home/user"), "~");
  assert.equal(terminalPromptLabel("/work/default-workspace/", "/home/user"), "default-workspace");
  assert.equal(terminalPromptLabel(undefined), "$");

  const clean = createTerminalBlock(doc, {
    command: "printf 'ok\\n'",
    cwd: "/work/default-workspace",
    streams: ["ok\n"],
    exitCode: 0,
  });
  assert.equal(clean.element.dataset.terminal, "");
  assert.equal(clean.element.find(n => n.className === "rsi-terminal-cwd")?.textContent, "default-workspace");
  assert.equal(clean.element.find(n => n.className === "rsi-terminal-status"), null);
  assert.ok(clean.element.find(n => n.className === "rsi-terminal-copy"));

  let resolveIntent;
  const intentPromise = new Promise(resolve => { resolveIntent = resolve; });
  const disclosure = createToolDisclosure(
    doc,
    {
      id: "tool-bash-1",
      role: "tool",
      toolName: "bash",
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
    undefined,
    undefined,
    undefined,
    undefined,
    undefined,
    () => "/work/default-workspace",
    () => intentPromise,
  );
  // Summary starts with capitalized "Bash" and NO "Exit code 0" badge
  const summary = disclosure.element.childNodes[0];
  assert.equal(summary.textContent, "Bash");
  assert.equal(disclosure.element.find(n => n.className.includes("rsi-exit-code")), null);

  disclosure.element.open = true;
  disclosure.setMounted(true);
  resolveIntent({ command: "printf 'check-1\\ncheck-2\\n'" });
  await intentPromise;
  await new Promise(r => setTimeout(r, 0));

  assert.match(summary.textContent, /Bash.*printf 'check-1\\ncheck-2\\n'/);
  const term = disclosure.element.find(n => n.dataset.terminal === "");
  assert.ok(term);
  assert.equal(term.find(n => n.className === "rsi-terminal-command")?.textContent, "printf 'check-1\\ncheck-2\\n'");
  assert.equal(term.find(n => n.className.includes("rsi-terminal-stream"))?.textContent, "check-1\ncheck-2");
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
