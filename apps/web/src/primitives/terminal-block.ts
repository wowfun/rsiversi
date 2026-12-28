import { t } from "../kernel/i18n.ts";
import { appendAnsiRun, visitAnsi } from "./ansi.ts";

export interface TerminalBlockOptions {
  command: string;
  cwd?: string | undefined;
  home?: string | undefined;
  stdout?: string | undefined;
  stderr?: string | undefined;
  failed?: boolean;
  running?: boolean | undefined;
  background?: boolean | undefined;
  jobPreview?: boolean;
  className?: string | undefined;
}

export interface TerminalBlockHandle {
  readonly element: HTMLElement;
  update(patch: Partial<Omit<TerminalBlockOptions,"className" | "jobPreview">>): void;
  hasVisibleOutput(): boolean;
  dispose(): void;
}

export function terminalPromptLabel(cwd: string | undefined, home?: string): string {
  if (!cwd) return "$";
  const trimmed = cwd.replace(/[/\\]+$/, "");
  if (home !== undefined && trimmed === home.replace(/[/\\]+$/, "")) return "~";
  const segment = trimmed.split(/[/\\]/).pop();
  return !segment ? cwd : segment;
}

// Locate eight rows at each edge without splitting or counting the middle.
function outputGap(text:string) {
  let head = -1;
  let tail = text.length;
  for (let row = 0; row < 8; row++) {
    head = text.indexOf("\n",head + 1);
    if (head < 0 || tail <= 0) return;
    tail = text.lastIndexOf("\n",tail - 1);
    if (tail <= head) return;
  }
  return {head,tail};
}

function renderStream(doc:Document, channel:"stdout" | "stderr", chunk:string, expanded:boolean, expand:()=>void) {
  const runs:{text:string; classes:string}[] = [];
  let text = "";
  visitAnsi(chunk, (part, classes) => {
    text += part;
    runs.push({text:part,classes});
  });
  if (!text.trim()) return;
  if (text.endsWith("\n")) text = text.slice(0,text.endsWith("\r\n") ? -2 : -1);
  const gap = expanded ? undefined : outputGap(text);
  const pre = doc.createElement("pre");
  pre.className = "rsi-terminal-stream";
  pre.setAttribute("role","group");
  pre.setAttribute("aria-label",t("tool." + channel));
  function lines(from:number,to:number) {
    let offset = 0;
    for (const run of runs) {
      const end = offset + run.text.length;
      if (end > from) appendAnsiRun(pre,run.text.slice(Math.max(0,from - offset),to - offset),run.classes);
      if (end >= to) break;
      offset = end;
    }
  }
  if (gap) {
    lines(0,gap.head);
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-terminal-more";
    button.textContent = t("tool.showLines");
    button.onclick = expand;
    pre.append(button);
    lines(gap.tail + 1,text.length);
  } else lines(0,text.length);
  return pre;
}

function frame(doc: Document, className?: string) {
  const root = doc.createElement("div");
  root.className = "rsi-terminal-card" + (className ? " " + className : "");
  root.dataset.terminal = "";

  const header = doc.createElement("div");
  header.className = "rsi-terminal-banner";
  header.dataset.terminalBanner = "";

  root.append(header);
  return {root,header};
}

/** A proposed command has neither output nor a run state. Preserve every line break. */
export function createTerminalPreview(doc: Document, command: string) {
  const {root,header} = frame(doc,"rsi-terminal-preview");
  const literal = doc.createElement("pre");
  literal.className = "rsi-terminal-command";
  literal.textContent = command;
  header.append(literal);
  return root;
}

export function createTerminalBlock(doc: Document, initial: TerminalBlockOptions): TerminalBlockHandle {
  const jobPreview = initial.jobPreview;
  let state = initial;
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  let copied = false;
  let visibleOutput = false;
  const {root,header} = frame(doc,state.className);
  const prompt = doc.createElement("div");
  prompt.className = "rsi-terminal-prompt";

  const copyBtn = doc.createElement("button");
  copyBtn.type = "button";
  copyBtn.className = "rsi-terminal-copy";
  copyBtn.addEventListener("click", () => {
    const payload = jobPreview ? state.command : [state.stdout, state.stderr].filter(Boolean).join("\n");
    void doc.defaultView?.navigator?.clipboard?.writeText?.(payload)?.catch(() => {});
    copied = true;
    copyBtn.textContent = t("terminal.copied");
    if (copyTimer !== undefined) clearTimeout(copyTimer);
    copyTimer = setTimeout(() => {
      copied = false;
      copyTimer = undefined;
      if (copyBtn.isConnected) copyBtn.textContent = t("terminal.copy");
    }, 1500);
  });

  header.append(prompt);

  const emptyEl = doc.createElement("div");
  emptyEl.className = "rsi-terminal-empty";

  const outputBox = doc.createElement("div");
  outputBox.className = "rsi-terminal-output";
  outputBox.dataset.terminalOutput = "";

  if (jobPreview) {
    outputBox.tabIndex = 0;
    outputBox.setAttribute("role","group");
    outputBox.setAttribute("aria-label",t("history.source.command"));
  }
  const channels: {stdout?: HTMLPreElement | undefined; stderr?: HTMLPreElement | undefined} = {};
  let expanded = !!jobPreview;

  function expand() {
    expanded = true;
    render();
    outputBox.tabIndex = -1;
    outputBox.focus({preventScroll:true});
  }

  function render(previous?:TerminalBlockOptions) {
    const running = state.running === true;
    const background = state.background === true;
    const hadOutput = visibleOutput;
    for (const key of ["stdout","stderr"] as const) {
      const text = state[key];
      if (previous && previous[key] === text && previous.background === state.background) continue;
      channels[key]?.remove();
      const pre = text && !background ? renderStream(doc,key,text,expanded,expand) : undefined;
      channels[key] = pre;
      if (pre) outputBox.insertBefore(pre,key === "stdout" ? channels.stderr ?? null : null);
    }
    visibleOutput = !!(channels.stdout || channels.stderr);

    const dotState = running ? "ongoing" : state.failed ? "error" : "done";
    const showState = !jobPreview && (!background || running);

    if (!previous || state.command !== previous.command || state.cwd !== previous.cwd ||
        state.home !== previous.home || (!jobPreview && (state.running !== previous.running ||
          state.background !== previous.background || state.failed !== previous.failed))) {
      prompt.replaceChildren();
      if (showState) {
        const sr = doc.createElement("span");
        sr.className = "rsi-sr-only";
        sr.dataset.terminalStateLabel = "";
        sr.textContent = t(
          dotState === "ongoing" ? "tasks.running" : dotState === "error" ? "tasks.failed" : "tasks.completed",
        );
        prompt.append(sr);
      }
      const cmdText = state.command.endsWith("\n") ? state.command.slice(0, -1) : state.command;
      const cmdLines = (cmdText || "").split("\n");
      for (let idx = 0; idx < cmdLines.length; idx++) {
        const row = doc.createElement("div");
        row.className = "rsi-terminal-prompt-line";
        if (idx === 0 && showState) {
          const dot = doc.createElement("span");
          dot.className = "rsi-terminal-dot";
          dot.dataset.state = dotState;
          dot.setAttribute("aria-hidden", "true");
          row.append(dot);
        }
        const cwdEl = doc.createElement("span");
        cwdEl.className = "rsi-terminal-cwd";
        cwdEl.dataset.terminalPrompt = "";
        cwdEl.textContent = idx > 0 || !state.cwd ? "$" : terminalPromptLabel(state.cwd, state.home);
        const codeEl = doc.createElement("code");
        codeEl.className = "rsi-terminal-command";
        codeEl.textContent = cmdLines[idx]!;
        row.append(cwdEl, codeEl);
        prompt.append(row);
      }
    }

    if (previous && hadOutput === visibleOutput && state.running === previous.running &&
        state.background === previous.background) return;
    if (running) root.dataset.running = "";
    else delete root.dataset.running;
    const showCopy = jobPreview || (!background && !running && visibleOutput);
    if (showCopy) {
      copyBtn.textContent = t(copied ? "terminal.copied" : "terminal.copy");
      if (copyBtn.parentNode !== header) header.append(copyBtn);
    } else if (copyBtn.parentNode === header) {
      copyBtn.remove();
    }

    const showBody = !background && (!running || visibleOutput);
    if (showBody) {
      root.dataset.body = "";
      if (!visibleOutput) {
        if (outputBox.parentNode === root) outputBox.remove();
        emptyEl.textContent = t("tool.noOutput");
        if (emptyEl.parentNode !== root) root.append(emptyEl);
      } else {
        if (emptyEl.parentNode === root) emptyEl.remove();
        if (outputBox.parentNode !== root) root.append(outputBox);
      }
    } else {
      delete root.dataset.body;
      if (emptyEl.parentNode === root) emptyEl.remove();
      if (outputBox.parentNode === root) outputBox.remove();
    }
  }

  render();

  return {
    element: root,
    update(patch) {
      const previous = state;
      state = { ...state, ...patch };
      render(previous);
    },
    hasVisibleOutput: () => visibleOutput,
    dispose() {
      if (copyTimer !== undefined) clearTimeout(copyTimer);
      copyTimer = undefined;
    },
  };
}
