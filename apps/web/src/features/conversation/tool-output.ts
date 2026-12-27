import { appendAnsi } from "../../primitives/ansi.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
import { createFenceBlock } from "../../primitives/syntax-highlight.ts";
import { createTerminalBlock, type TerminalBlockHandle } from "../../primitives/terminal-block.ts";
import type { Todo } from "../../models/session-observations.ts";
import { renderTodoResult } from "../composer/todo-dock.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import type { ConversationEntry, RecordedToolResult, ToolIntentMeta } from "../../models/session-store.ts";
import { sanitizeLinkHref } from "../../plugins/markdown.ts";

function resolveShellCwd(workdir: string | undefined, sessionCwd: string | undefined): string | undefined {
  if (!workdir) return sessionCwd;
  if (!sessionCwd || /^([/\\]|[A-Za-z]:[/\\])/.test(workdir)) return workdir;
  const sep = sessionCwd.includes("\\") && !sessionCwd.includes("/") ? "\\" : "/";
  return `${sessionCwd.replace(/[/\\]+$/, "")}${sep}${workdir}`;
}

function firstCommandLine(command: string | undefined): string | undefined {
  if (!command) return undefined;
  const first = command.split("\n").find(line => line.trim().length > 0);
  return first?.trim();
}

const SUBAGENT_TOOLS = new Set([
  "spawn_agent", "wait_agent", "list_agents", "send_message", "followup_task", "interrupt_agent", "read_agent_result",
]);

function str(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function lastPathSegment(value: unknown): string | undefined {
  if (Array.isArray(value) && value.length) {
    const last = value[value.length - 1];
    return typeof last === "string" ? last : typeof last === "number" ? String(last) : undefined;
  }
  return str(value);
}

function toolLeadingIcon(name: string): WorkbenchIcon {
  if (SUBAGENT_TOOLS.has(name)) return "agents-outline";
  if (name === "bash" || name === "pwsh") return "terminal";
  if (name === "read" || name === "file_read") return "browse-outline";
  if (name === "edit" || name === "write" || name === "apply_patch") return "edit-outline";
  if (name === "grep" || name === "glob") return "search";
  if (name === "todo_write") return "list";
  if (name === "web_fetch" || name === "web_search") return "globe";
  return "cube";
}

function createDetailsCard(doc: Document): { root: HTMLElement; list: HTMLUListElement } {
  const root = doc.createElement("div");
  root.className = "rsi-tool-details";
  const list = doc.createElement("ul");
  list.className = "rsi-tool-details-list";
  root.append(list);
  return { root, list };
}

function appendDetailFields(doc: Document, parent: HTMLElement, rows: readonly [string, string][]) {
  if (!rows.length) return;
  const dl = doc.createElement("dl");
  dl.className = "rsi-tool-details-fields";
  for (const [label, value] of rows) {
    const wrap = doc.createElement("div");
    wrap.className = "rsi-tool-details-field";
    const dt = doc.createElement("dt");
    dt.textContent = label;
    const dd = doc.createElement("dd");
    dd.textContent = value;
    wrap.append(dt, dd);
    dl.append(wrap);
  }
  parent.append(dl);
}

function appendDetailGroup(doc: Document, parent: HTMLElement, label: string, bodyText: string) {
  const group = doc.createElement("details");
  group.className = "rsi-tool-details-group";
  const summary = doc.createElement("summary");
  summary.append(icon(doc, "chevron-right"), doc.createTextNode(label));
  const content = doc.createElement("pre");
  content.className = "rsi-tool-details-prose";
  content.textContent = bodyText;
  group.append(summary, content);
  parent.append(group);
}

function createStatusBadge(doc: Document, label: string, tone: "info" | "success" | "warning" | "error" | "neutral") {
  const badge = doc.createElement("span");
  badge.className = "rsi-tool-details-badge";
  if (tone !== "neutral") badge.dataset.tone = tone;
  badge.textContent = label;
  return badge;
}

function createOpenSubagentAction(
  doc: Document,
  sessionId: string,
  label: string,
  onOpenSubagent?: (sessionId: string, label: string) => void,
) {
  if (!onOpenSubagent) return null;
  const btn = doc.createElement("button");
  btn.type = "button";
  btn.className = "rsi-btn-ghost rsi-tool-details-open";
  btn.dataset.action = "open-subagent-sidebar";
  btn.dataset.sessionId = sessionId;
  btn.append(doc.createTextNode(t("tool.subagent.openInSidebar")), icon(doc, "chevron-right"));
  btn.onclick = () => onOpenSubagent(sessionId, label);
  return btn;
}

export type OpenSubagentFromTool = (sessionId: string, label: string) => void;

/** Exact wire result shapes emitted by `crates/rsi-agent/tools/src/lib.rs` and `structured.rs`. */
type AgentNodeWireState = "running" | "ready" | "idle";
type AgentMessageWireState = "pending" | "claimed" | "discarded";

function agentNodeState(value: unknown): AgentNodeWireState | undefined {
  return value === "running" || value === "ready" || value === "idle" ? value : undefined;
}

function agentMessageState(value: unknown): AgentMessageWireState | undefined {
  return value === "pending" || value === "claimed" || value === "discarded" ? value : undefined;
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

type RecordedImage = {id:string; mime:string; width:number; height:number; bytes:number};

/** Build a settled result on disclosure. All content comes from the recorded call. */
export function renderToolOutput(
  doc: Document,
  entry: Pick<ConversationEntry, "toolName" | "toolMeta" | "toolResult" | "isError" | "text">,
  gallery?: (parent: HTMLElement, images: RecordedImage[]) => void,
  baseline?: () => Todo[] | null | undefined,
  onOpenSubagent?: OpenSubagentFromTool,
  sessionCwd?: string,
  onTerminal?: (handle: TerminalBlockHandle) => void,
): HTMLElement {
  const body = doc.createElement("div");
  body.className = "rsi-tool-output";
  const result = entry.toolResult;
  const value = record(result?.value);
  const text = (tag: "pre" | "p" | "strong", value: string, parent: HTMLElement = body) => {
    const el = doc.createElement(tag);
    el.textContent = value;
    parent.append(el);
    return el;
  };
  const content = result?.content;
  let images: RecordedImage[] | undefined;
  if (Array.isArray(content)) {
    for (const block of content) {
      if (block?.type === "image" && block.media) (images ??= []).push(block.media);
    }
  }
  const recordedText = () => {
    if (!Array.isArray(content)) return "";
    let output: string | undefined;
    for (const block of content) {
      if (block?.type !== "text" || typeof block.text !== "string") continue;
      output = output === undefined ? block.text : output + "\n" + block.text;
    }
    return output ?? "";
  };
  switch (entry.toolName) {
    case "external_agent": {
      const snapshot = record(value?.data);
      if (!snapshot || entry.isError || result?.is_error || typeof value?.conversation !== "string"
          || snapshot.id !== value.conversation || typeof snapshot.endpoint !== "string"
          || typeof value.operation !== "string" || typeof snapshot.status !== "string") break;
      const operation = "tool.external." + value.operation;
      const state = "tool.external." + snapshot.status;
      const title = t(operation);
      const label = t(state);
      if (title === operation || label === state) break;
      text("strong", title + " · " + snapshot.endpoint);
      text("p", t("tool.external.state", {state: label}));
      text("pre", value.conversation);
      break;
    }
    case "run_code": {
      if (result && !entry.isError && !result.is_error && "value" in result) {
        body.classList.add("rsi-tool-preview");
        text("pre", JSON.stringify(result.value, null, 2));
      } else if (typeof value?.error === "string") {
        text("pre", value.error);
      }
      break;
    }
    case "report_result": {
      if (value && !entry.isError && !result?.is_error) {
        body.classList.add("rsi-tool-preview");
        text("pre", JSON.stringify(value, null, 2));
      }
      break;
    }
    case "bash":
    case "pwsh": {
      const stdout = record(value?.stdout);
      const stderr = record(value?.stderr);
      if (!value || !stdout || !stderr) break;
      const streams: string[] = [];
      if (typeof stdout.text === "string" && stdout.text) streams.push(stdout.text);
      if (typeof stderr.text === "string" && stderr.text) streams.push(stderr.text);
      const term = createTerminalBlock(doc, {
        command: entry.toolMeta?.command ?? "",
        cwd: resolveShellCwd(entry.toolMeta?.workdir, sessionCwd),
        streams,
        exitCode: typeof value.exit_code === "number" ? value.exit_code : undefined,
        signal: typeof value.signal === "number" || typeof value.signal === "string" ? value.signal : undefined,
        background: entry.toolMeta?.background === true,
        className: "rsi-tool-terminal",
      });
      onTerminal?.(term);
      body.append(term.element);
      for (const [key, stream] of [["stdout", stdout], ["stderr", stderr]] as const) {
        if (stream.truncated) {
          const note = text("p", t("tool.streamTruncated", { stream: t("tool." + key) }));
          note.className = "rsi-terminal-truncated";
        }
      }
      break;
    }
    case "file_read":
    case "read": {
      if (!value || entry.isError) break;
      const page = recordedText();
      if (!page) break;
      const split = entry.toolName === "file_read" && page.startsWith('File "') ? page.indexOf("\n") : -1;
      const pre = text("pre", "");
      if (entry.toolName === "read" && typeof value.shown_start === "number") {
        let cursor = 0;
        for (const prefix of page.matchAll(/^L\d+: /gm)) {
          if (prefix.index > cursor) pre.append(page.slice(cursor, prefix.index));
          const line = doc.createElement("span");
          line.className = "rsi-line-number";
          line.textContent = prefix[0];
          pre.append(line);
          cursor = prefix.index + prefix[0].length;
        }
        pre.append(page.slice(cursor));
      } else pre.textContent = split >= 0 ? page.slice(split + 1) : page;
      if (entry.toolName === "file_read" && value.has_more) text("p", t("tool.readMore"));
      break;
    }
    case "grep":
    case "glob": {
      const output = recordedText();
      const count = value?.count ?? value?.matches;
      if (typeof count !== "number" || !output) break;
      text("strong", t("tool.matches", {count}));
      text("pre", output);
      break;
    }
    case "apply_patch": {
      const evidence = record(value?.evidence);
      if (evidence?.version !== 1 || !Array.isArray(evidence.diffs) || !Array.isArray(value?.effects)) break;
      let nextDiff = 0;
      for (const [index,item] of value.effects.entries()) {
        const effect = record(item);
        if (typeof effect?.path === "string") text("strong", effect.path);
        const diff = record(evidence.diffs[nextDiff]);
        if (diff?.effect === index && typeof diff.unified_diff === "string") {
          const source = doc.createTextNode(diff.unified_diff);
          const block = createFenceBlock(doc, source, "diff");
          const pre = doc.createElement("pre");
          pre.append(source);
          block.append(pre);
          body.append(block);
          nextDiff++;
        }
      }
      if (evidence.omitted) text("p", t("tool.diffOmitted"));
      const failure = record(value.failure)?.message;
      if (typeof failure === "string") text("p", failure);
      break;
    }
    case "web_fetch":
    case "web_search": {
      if (value?.version !== 1 || !Array.isArray(value.sources)) break;
      if (typeof value.request === "string") text("strong", value.request);
      for (const item of value.sources) {
        const source = record(item);
        if (typeof source?.url !== "string") continue;
        const section = doc.createElement("div");
        const title = typeof source.title === "string" && source.title ? source.title : source.url;
        const url = sanitizeLinkHref(source.url);
        if (url?.startsWith("https://") || url?.startsWith("http://")) {
          const link = doc.createElement("a");
          link.textContent = title;
          link.href = url;
          link.target = "_blank";
          link.rel = "noopener noreferrer";
          section.append(link);
        } else text("strong", title, section);
        if (typeof source.text === "string" && source.text) text("p", source.text, section);
        body.append(section);
      }
      if (value.truncated || value.omitted) text("p", t("tool.sourcesIncomplete"));
      if (value.sources.length === 0) text("p", t("tool.noSources"));
      break;
    }
    case "todo_write": {
      if (Array.isArray(value?.todos) && !entry.isError) renderTodoResult(body, value.todos, baseline?.());
      break;
    }
    case "spawn_agent": {
      if (!value || entry.isError || result?.is_error) break;
      const sessionId = str(value.session_id);
      const messageId = str(value.message_id);
      const taskName = entry.toolMeta?.taskName ?? lastPathSegment(value.path);
      const pathText = Array.isArray(value.path) ? value.path.join(" / ") : undefined;
      const { root, list } = createDetailsCard(doc);
      const li = doc.createElement("li");
      li.className = "rsi-tool-details-item";
      const heading = doc.createElement("div");
      heading.className = "rsi-tool-details-heading";
      const headingText = doc.createElement("span");
      headingText.className = "rsi-tool-details-text";
      headingText.textContent = t("tool.subagent.started");
      heading.append(headingText);
      const openBtn = sessionId ? createOpenSubagentAction(doc, sessionId, taskName || sessionId, onOpenSubagent) : null;
      if (openBtn) heading.append(openBtn);
      li.append(heading);
      const fields: [string, string][] = [];
      if (taskName) fields.push([t("tool.subagent.fieldName"), taskName]);
      if (sessionId) fields.push([t("tool.subagent.fieldId"), sessionId]);
      if (pathText && pathText !== taskName) fields.push([t("tool.subagent.fieldPath"), pathText]);
      if (messageId) fields.push([t("tool.subagent.fieldMessageId"), messageId]);
      appendDetailFields(doc, li, fields);
      if (entry.toolMeta?.message) {
        appendDetailGroup(doc, li, t("tool.subagent.taskContent"), entry.toolMeta.message);
      }
      list.append(li);
      body.append(root);
      break;
    }
    case "wait_agent": {
      if (!value || entry.isError || result?.is_error) break;
      const status = str(value.status);
      if (!status) break;
      const { root, list } = createDetailsCard(doc);
      const li = doc.createElement("li");
      li.className = "rsi-tool-details-item";
      const heading = doc.createElement("div");
      heading.className = "rsi-tool-details-heading";
      const headingText = doc.createElement("span");
      headingText.className = "rsi-tool-details-text";
      headingText.textContent = t("tool.subagent.waitResult");
      const badgeLabel = status === "changed" ? t("tool.subagent.statusChanged")
        : status === "timed_out" ? t("tool.subagent.statusTimedOut")
        : status === "no_progress" ? t("tool.subagent.statusNoProgress") : status;
      const tone = status === "changed" ? "success" : status === "timed_out" ? "warning" : "neutral";
      heading.append(headingText, createStatusBadge(doc, badgeLabel, tone));
      li.append(heading);
      list.append(li);
      body.append(root);
      break;
    }
    case "list_agents": {
      if (!value || entry.isError || result?.is_error || !Array.isArray(value.agents)) break;
      const { root, list } = createDetailsCard(doc);
      if (!value.agents.length) {
        const empty = doc.createElement("p");
        empty.className = "rsi-tool-details-empty";
        empty.textContent = t("tool.subagent.noAgents");
        root.replaceChildren(empty);
      } else {
        for (const raw of value.agents) {
          const item = record(raw);
          if (!item) continue;
          const li = doc.createElement("li");
          li.className = "rsi-tool-details-item";
          const sessionId = str(item.session_id);
          const taskName = str(item.task_name) ?? sessionId ?? "";
          const state = agentNodeState(item.state);
          const heading = doc.createElement("div");
          heading.className = "rsi-tool-details-heading";
          const titleEl = doc.createElement("span");
          titleEl.className = "rsi-tool-details-text";
          titleEl.textContent = taskName;
          heading.append(titleEl);
          if (state) {
            const label = state === "running" ? t("sessionPanel.running")
              : state === "ready" ? t("tool.subagent.stateReady")
              : t("sessionPanel.idle");
            const tone = state === "running" ? "info" : state === "ready" ? "warning" : "neutral";
            heading.append(createStatusBadge(doc, label, tone));
          }
          const openBtn = sessionId ? createOpenSubagentAction(doc, sessionId, taskName || sessionId, onOpenSubagent) : null;
          if (openBtn) heading.append(openBtn);
          li.append(heading);
          const pathText = Array.isArray(item.path) ? item.path.join(" / ") : undefined;
          const fields: [string, string][] = [];
          if (sessionId && sessionId !== taskName) fields.push([t("tool.subagent.fieldId"), sessionId]);
          if (pathText && pathText !== taskName) fields.push([t("tool.subagent.fieldPath"), pathText]);
          appendDetailFields(doc, li, fields);
          list.append(li);
        }
      }
      body.append(root);
      break;
    }
    case "send_message":
    case "followup_task": {
      if (!value || entry.isError || result?.is_error) break;
      const state = agentMessageState(value.state);
      const messageId = str(value.message_id);
      if (!state && !messageId) break;
      const targetId = entry.toolMeta?.target;
      const { root, list } = createDetailsCard(doc);
      const li = doc.createElement("li");
      li.className = "rsi-tool-details-item";
      const heading = doc.createElement("div");
      heading.className = "rsi-tool-details-heading";
      const headingText = doc.createElement("span");
      headingText.className = "rsi-tool-details-text";
      headingText.textContent = t(entry.toolName === "followup_task" ? "tool.subagent.followup" : "tool.subagent.send");
      heading.append(headingText);
      if (state) {
        const badgeLabel = state === "pending" ? t("tool.subagent.queued")
          : state === "claimed" ? t("tool.subagent.delivered")
          : t("tool.subagent.discarded");
        const tone = state === "claimed" ? "success" : state === "pending" ? "info" : "error";
        heading.append(createStatusBadge(doc, badgeLabel, tone));
      }
      const openBtn = targetId ? createOpenSubagentAction(doc, targetId, targetId, onOpenSubagent) : null;
      if (openBtn) heading.append(openBtn);
      li.append(heading);
      const fields: [string, string][] = [];
      if (targetId) fields.push([t("tool.subagent.fieldTarget"), targetId]);
      if (messageId) fields.push([t("tool.subagent.fieldMessageId"), messageId]);
      appendDetailFields(doc, li, fields);
      if (entry.toolMeta?.message) {
        appendDetailGroup(doc, li, t("tool.subagent.messageContent"), entry.toolMeta.message);
      }
      list.append(li);
      body.append(root);
      break;
    }
    case "interrupt_agent": {
      if (!value || entry.isError || result?.is_error) break;
      if (typeof value.accepted !== "boolean" && typeof value.already_terminal !== "boolean") break;
      const targetId = entry.toolMeta?.target;
      const { root, list } = createDetailsCard(doc);
      const li = doc.createElement("li");
      li.className = "rsi-tool-details-item";
      const heading = doc.createElement("div");
      heading.className = "rsi-tool-details-heading";
      const headingText = doc.createElement("span");
      headingText.className = "rsi-tool-details-text";
      headingText.textContent = t("tool.subagent.interrupt");
      const badgeLabel = value.already_terminal === true ? t("tool.subagent.alreadyTerminal")
        : value.accepted === true ? t("tool.subagent.interrupted")
        : t("tool.subagent.notAccepted");
      const tone = value.already_terminal === true ? "neutral" : value.accepted === true ? "warning" : "neutral";
      heading.append(headingText, createStatusBadge(doc, badgeLabel, tone));
      const openBtn = targetId ? createOpenSubagentAction(doc, targetId, targetId, onOpenSubagent) : null;
      if (openBtn) heading.append(openBtn);
      li.append(heading);
      if (targetId) appendDetailFields(doc, li, [[t("tool.subagent.fieldTarget"), targetId]]);
      list.append(li);
      body.append(root);
      break;
    }
    case "read_agent_result": {
      if (!value || entry.isError || result?.is_error || typeof value.fragment !== "string") break;
      const locator = record(value.locator);
      const childId = entry.toolMeta?.target ?? str(locator?.child_session_id);
      const { root, list } = createDetailsCard(doc);
      const li = doc.createElement("li");
      li.className = "rsi-tool-details-item";
      const heading = doc.createElement("div");
      heading.className = "rsi-tool-details-heading";
      const headingText = doc.createElement("span");
      headingText.className = "rsi-tool-details-text";
      headingText.textContent = t("tool.subagent.readResult");
      const complete = value.complete === true;
      heading.append(
        headingText,
        createStatusBadge(doc, t(complete ? "tool.subagent.resultComplete" : "tool.subagent.resultPartial"), complete ? "success" : "info"),
      );
      const openBtn = childId ? createOpenSubagentAction(doc, childId, childId, onOpenSubagent) : null;
      if (openBtn) heading.append(openBtn);
      li.append(heading);
      const fields: [string, string][] = [];
      if (childId) fields.push([t("tool.subagent.fieldTarget"), childId]);
      if (typeof value.total_bytes === "number") {
        const offset = typeof value.offset === "number" ? value.offset : 0;
        const end = typeof value.next_offset === "number" ? value.next_offset : value.total_bytes;
        fields.push([t("tool.subagent.fieldBytes"), `${offset}–${end} / ${value.total_bytes} B`]);
      }
      appendDetailFields(doc, li, fields);
      if (value.fragment) {
        const pre = doc.createElement("pre");
        pre.className = "rsi-tool-details-prose";
        pre.textContent = value.fragment;
        li.append(pre);
      }
      list.append(li);
      body.append(root);
      break;
    }
  }
  if (!body.childNodes.length) {
    const structured = images ? result?.value : result ?? {};
    const output = recordedText() || entry.text || (structured != null && JSON.stringify(structured, null, 2));
    if (output) {
      const preview = text("pre", output);
      (images ? preview : body).classList.add("rsi-tool-preview");
    }
  }
  if (images) {
    gallery?.(body, images);
    for (const {mime, width, height, bytes} of images) {
      text("p", t("tool.imageInfo", {mime, width, height, bytes}));
    }
  }
  return body;
}

type ReadRecordedTool = (signal: AbortSignal) => Promise<RecordedToolResult>;

function recordedResult(doc: Document, read: ReadRecordedTool) {
  const element = doc.createElement("details");
  element.className = "rsi-recorded-result";
  const summary = doc.createElement("summary");
  summary.append(icon(doc, "chevron-right"), doc.createTextNode(t("tool.raw")));
  const body = doc.createElement("div");
  body.className = "rsi-tool-output";
  element.append(summary, body);
  let request: AbortController | undefined;
  const clear = () => {
    request?.abort();
    request = undefined;
    body.replaceChildren();
  };
  element.ontoggle = async () => {
    if (!element.open) return clear();
    if (request) return;
    request = new AbortController();
    const {signal} = request;
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t("tool.raw.loading");
    body.append(status);
    try {
      const {contract,raw} = await read(signal);
      if (signal.aborted) return;
      status.textContent = contract.kind === "matched"
        ? t("tool.raw.matched", {id:contract.id, version:contract.version})
        : t("tool.raw." + contract.kind);
      if (raw.more && contract.kind === "matched" && contract.fields.length) {
        const fields = doc.createElement("dl");
        for (const [label,value] of contract.fields) {
          const title = doc.createElement("dt");
          title.textContent = label;
          const field = doc.createElement("dd");
          field.textContent = value;
          fields.append(title,field);
        }
        body.append(fields);
      }
      const json = doc.createElement("pre");
      json.textContent = raw.text;
      json.tabIndex = 0;
      json.setAttribute("aria-label", t("tool.raw"));
      body.append(json);
      if (raw.more) {
        const note = doc.createElement("p");
        note.textContent = t("tool.raw.shortened");
        body.append(note);
      }
    } catch {
      if (!signal.aborted) status.textContent = t("tool.raw.failed");
    }
  };
  return {element, dispose() { element.ontoggle = null; clear(); element.remove(); }};
}

export type ReadShellIntentMeta = (signal: AbortSignal) => Promise<ToolIntentMeta | undefined>;

export function createToolDisclosure(
  doc: Document,
  entry: ConversationEntry,
  owner?: SlotAuthorityHandle,
  read?: ReadRecordedTool,
  imageView?: SlotAuthorityHandle,
  baseline?: () => Todo[] | null | undefined,
  onOpenSubagent?: OpenSubagentFromTool,
  getCwd?: () => string | undefined,
  readShellIntent?: ReadShellIntentMeta,
  onInspect?: () => void,
) {
  const element = doc.createElement("details");
  element.className = "rsi-tool-result";
  const name = entry.toolName ?? "tool";
  const isShellTool = name === "bash" || name === "pwsh";
  element.dataset.toolName = name;
  const summary = doc.createElement("summary");

  const leading = doc.createElement("span");
  leading.className = "rsi-process-leading";
  leading.setAttribute("aria-hidden", "true");
  const baseIcon = icon(doc, toolLeadingIcon(name));
  baseIcon.classList.add("rsi-tool-icon-base");
  const toggleIcon = icon(doc, "chevron-down");
  toggleIcon.classList.add("rsi-tool-icon-toggle");
  leading.append(baseIcon, toggleIcon);

  const value = record(entry.toolResult?.value);
  let titleText = name === "bash" ? t("tool.bash") : name === "pwsh" ? "PowerShell" : (entry.toolName || t("tool.result"));
  let summaryText: string | undefined = isShellTool ? firstCommandLine(entry.toolMeta?.command) : undefined;
  let summaryError = false;

  if (name === "spawn_agent") {
    titleText = t("tool.subagent.spawn");
    summaryText = entry.toolMeta?.taskName ?? lastPathSegment(value?.path) ?? str(value?.session_id);
  } else if (name === "wait_agent") {
    const waitStatus = str(value?.status);
    titleText = waitStatus === "changed" ? t("tool.subagent.waitChanged")
      : waitStatus === "timed_out" ? t("tool.subagent.waitTimedOut")
      : waitStatus === "no_progress" ? t("tool.subagent.waitIdle")
      : t("tool.subagent.wait");
  } else if (name === "list_agents") {
    titleText = t("tool.subagent.list");
    if (Array.isArray(value?.agents)) summaryText = t("tool.subagent.listCount", { count: value.agents.length });
  } else if (name === "send_message") {
    titleText = t("tool.subagent.send");
    summaryText = entry.toolMeta?.target;
  } else if (name === "followup_task") {
    titleText = t("tool.subagent.followup");
    summaryText = entry.toolMeta?.target;
  } else if (name === "interrupt_agent") {
    titleText = t("tool.subagent.interrupt");
    summaryText = entry.toolMeta?.target;
  } else if (name === "read_agent_result") {
    titleText = t("tool.subagent.readResult");
    summaryText = entry.toolMeta?.target ?? str(record(value?.locator)?.child_session_id);
  }

  const titleEl = doc.createElement("span");
  titleEl.className = "rsi-process-title";
  titleEl.textContent = titleText;
  summary.append(leading, titleEl);

  let summaryDetailEl: HTMLElement | undefined;
  let summaryDotEl: HTMLElement | undefined;
  const appendDot = () => {
    const sep = doc.createElement("span");
    sep.className = "rsi-process-sep";
    sep.setAttribute("aria-hidden", "true");
    summary.append(sep);
    return sep;
  };

  if (entry.isError) {
    summaryError = true;
    appendDot();
    const fail = doc.createElement("span");
    fail.className = "rsi-process-summary is-error";
    fail.textContent = t("tool.failed");
    summary.append(fail);
  } else if (summaryText) {
    summaryDotEl = appendDot();
    const detail = doc.createElement("span");
    detail.className = "rsi-process-summary";
    detail.textContent = summaryText;
    summaryDetailEl = detail;
    summary.append(detail);
  } else if (name === "read" || name === "file_read") {
    let label: unknown;
    if (name === "read") label = value?.path;
    else {
      const content = entry.toolResult?.content;
      const first = Array.isArray(content) ? content[0] : undefined;
      if (first?.type === "text" && typeof first.text === "string" && first.text.startsWith('File "')) {
        const end = first.text.indexOf("\n");
        if (end > 0) label = first.text.slice(0, end);
      }
    }
    if (typeof label === "string" && label) {
      appendDot();
      const path = doc.createElement("bdi");
      path.className = "rsi-process-summary";
      path.textContent = path.title = label;
      summary.append(path);
    }
  }
  let exitBadgeEl: HTMLElement | undefined;
  if (!summaryError && isShellTool) {
    if (typeof value?.signal === "number" || typeof value?.signal === "string") {
      const badge = doc.createElement("span");
      badge.className = "rsi-exit-code";
      badge.textContent = t("tool.signal", { signal: value.signal });
      exitBadgeEl = badge;
      summary.append(badge);
    } else if (typeof value?.exit_code === "number" && value.exit_code !== 0) {
      const badge = doc.createElement("span");
      badge.className = "rsi-exit-code";
      badge.textContent = t("tool.exit", { code: value.exit_code });
      exitBadgeEl = badge;
      summary.append(badge);
    }
  }
  const output = doc.createElement("div");
  element.append(summary, output);
  let outlet: SlotOutletController | undefined;
  let raw: ReturnType<typeof recordedResult> | undefined;
  let terminalHandle: TerminalBlockHandle | undefined;
  let intentFetch: AbortController | undefined;
  let mounted = false;

  function hydrateShellSummary(cmd: string | undefined) {
    const line = firstCommandLine(cmd);
    if (!line || summaryError) return;
    if (!summaryDetailEl) {
      const sep = doc.createElement("span");
      sep.className = "rsi-process-sep";
      sep.setAttribute("aria-hidden", "true");
      const detail = doc.createElement("span");
      detail.className = "rsi-process-summary";
      summaryDotEl = sep;
      summaryDetailEl = detail;
      summary.insertBefore(sep, exitBadgeEl ?? null);
      summary.insertBefore(detail, exitBadgeEl ?? null);
    }
    if (summaryDetailEl.textContent !== line) summaryDetailEl.textContent = line;
  }

  function sync() {
    if (element.open && mounted) {
      if (outlet || output.childNodes.length) return;
      const cwd = getCwd?.();
      const bindTerminal = (handle: TerminalBlockHandle) => {
        terminalHandle = handle;
      };
      if (owner) outlet = owner.mountOutlet(output, {
        entryKey: name,
        instanceId: entry.id,
        props: {toolName: entry.toolName, effectId: entry.effectId, result: entry.toolResult, text:entry.text},
        mountFallback(host) {
          let gallery: SlotOutletController | undefined;
          host.replaceChildren(renderToolOutput(doc, entry, imageView && ((parent, images) => {
            const container = doc.createElement("div");
            parent.append(container);
            gallery = imageView.mountOutlet(container, {
              props:{images, align:"start"},
              onSelection:(_, focused) => { if (focused) summary.focus({preventScroll:true}); },
            });
          }), baseline, onOpenSubagent, cwd, bindTerminal));
          return () => {
            terminalHandle?.dispose();
            terminalHandle = undefined;
            gallery?.dispose();
          };
        },
        onSelection:(_, focused) => { if (focused) summary.focus({preventScroll:true}); },
      });
      else output.append(renderToolOutput(doc, entry, undefined, baseline, onOpenSubagent, cwd, bindTerminal));
      if (isShellTool && !entry.toolMeta?.command && readShellIntent && !intentFetch) {
        intentFetch = new AbortController();
        const { signal } = intentFetch;
        void readShellIntent(signal).then(meta => {
          if (signal.aborted || !meta) return;
          entry.toolMeta = { ...entry.toolMeta, ...meta };
          hydrateShellSummary(meta.command);
          terminalHandle?.update({
            command: meta.command ?? "",
            cwd: resolveShellCwd(meta.workdir, getCwd?.()),
            background: meta.background === true,
          });
        }).catch(() => {});
      }
      if (onInspect && isShellTool) {
        const inspectBtn = doc.createElement("button");
        inspectBtn.type = "button";
        inspectBtn.className = "rsi-tool-inspect";
        inspectBtn.dataset.action = "inspect-tool";
        inspectBtn.append(icon(doc, "code-outline"), doc.createTextNode(t("tool.inspect")));
        inspectBtn.onclick = onInspect;
        output.append(inspectBtn);
      }
      if (read && !isShellTool) {
        raw = recordedResult(doc, read);
        element.append(raw.element);
      }
    } else {
      intentFetch?.abort();
      intentFetch = undefined;
      terminalHandle?.dispose();
      terminalHandle = undefined;
      raw?.dispose();
      raw = undefined;
      outlet?.dispose();
      outlet = undefined;
      if (output.childNodes.length) output.replaceChildren();
    }
  }
  element.ontoggle = sync;
  return {element, setMounted(value: boolean) { mounted = value; sync(); }};
}
