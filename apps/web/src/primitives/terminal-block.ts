import { t } from "../kernel/i18n.ts";
import { appendAnsi, hasVisibleAnsiOutput } from "./ansi.ts";

export interface TerminalBlockOptions {
  command: string;
  cwd?: string | undefined;
  home?: string | undefined;
  output?: string | undefined;
  streams?: readonly string[] | undefined;
  exitCode?: number | null | undefined;
  signal?: string | number | undefined;
  running?: boolean | undefined;
  background?: boolean | undefined;
  copyText?: string | undefined;
  runStateDot?: boolean | undefined;
  className?: string | undefined;
}

export interface TerminalBlockHandle {
  readonly element: HTMLElement;
  update(patch: Partial<TerminalBlockOptions>): void;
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

function statusPillLabel(
  exitCode: number | null | undefined,
  signal: string | number | undefined,
): string | undefined {
  if (signal !== undefined && signal !== null && signal !== "") {
    return t("tool.signal", { signal });
  }
  if (exitCode !== undefined && exitCode !== null && exitCode !== 0) {
    return t("tool.exit", { code: exitCode });
  }
  return undefined;
}

export function createTerminalBlock(doc: Document, initial: TerminalBlockOptions): TerminalBlockHandle {
  let state: TerminalBlockOptions = { ...initial };
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  let copied = false;
  let visibleOutput = false;

  const root = doc.createElement("div");
  root.className = "rsi-terminal-card" + (state.className ? " " + state.className : "");
  root.dataset.terminal = "";

  const header = doc.createElement("div");
  header.className = "rsi-terminal-banner";
  header.dataset.terminalBanner = "";

  const prompt = doc.createElement("div");
  prompt.className = "rsi-terminal-prompt";

  const statusPill = doc.createElement("span");
  statusPill.className = "rsi-terminal-status";

  const copyBtn = doc.createElement("button");
  copyBtn.type = "button";
  copyBtn.className = "rsi-terminal-copy";
  copyBtn.addEventListener("click", () => {
    const raw = state.streams ? state.streams.filter(Boolean).join("\n") : (state.output ?? "");
    const payload = state.copyText ?? raw;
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

  root.append(header);

  let prevCommand: string | undefined;
  let prevCwd: string | undefined;
  let prevHome: string | undefined;
  let prevShowDot: boolean | undefined;
  let prevDotState: string | undefined;
  let prevStreamsKey: string | undefined;

  function render() {
    const running = state.running === true;
    const background = state.background === true;
    const runStateDot = state.runStateDot !== false;
    const activeStreams = state.streams !== undefined
      ? state.streams.filter(s => s.length > 0)
      : state.output ? [state.output] : [];
    const streamsKey = activeStreams.join("\u0000\u0001");

    if (running) root.dataset.running = "";
    else delete root.dataset.running;

    if (streamsKey !== prevStreamsKey) {
      prevStreamsKey = streamsKey;
      outputBox.replaceChildren();
      visibleOutput = false;
      for (const chunk of activeStreams) {
        if (!hasVisibleAnsiOutput(chunk)) continue;
        visibleOutput = true;
        const normalized = chunk.endsWith("\r\n")
          ? chunk.slice(0, -2)
          : chunk.endsWith("\n")
            ? chunk.slice(0, -1)
            : chunk;
        const pre = doc.createElement("pre");
        pre.className = "rsi-terminal-stream";
        appendAnsi(pre, normalized);
        outputBox.append(pre);
      }
    }

    const status = background ? undefined : statusPillLabel(state.exitCode, state.signal);
    const dotState = running ? "ongoing" : status !== undefined ? "error" : "done";
    const showState = runStateDot && (!background || running);

    if (
      state.command !== prevCommand ||
      state.cwd !== prevCwd ||
      state.home !== prevHome ||
      showState !== prevShowDot ||
      dotState !== prevDotState
    ) {
      prevCommand = state.command;
      prevCwd = state.cwd;
      prevHome = state.home;
      prevShowDot = showState;
      prevDotState = dotState;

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

    if (status !== undefined) {
      statusPill.textContent = status;
      if (statusPill.parentNode !== header) header.insertBefore(statusPill, copyBtn.parentNode === header ? copyBtn : null);
    } else if (statusPill.parentNode === header) {
      statusPill.remove();
    }

    const showCopy = state.copyText !== undefined || (!background && !running && visibleOutput);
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
      state = { ...state, ...patch };
      render();
    },
    hasVisibleOutput: () => visibleOutput,
    dispose() {
      if (copyTimer !== undefined) clearTimeout(copyTimer);
      copyTimer = undefined;
    },
  };
}
