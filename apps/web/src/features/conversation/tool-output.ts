import { createUserText } from "../secret-mask/user-message.ts";
import { observeJobOutput } from "./job-output.ts";
import { icon } from "../../primitives/icon.ts";
import { collectPresentedFiles } from "./presented-files.ts";
import { workspacePathText, workspaceRelative } from "../files/file-path.ts";
import { activityIcon, toolActivity, toolSeat } from "./tool-activity.ts";
import { recordedCode } from "../../primitives/syntax-highlight.ts";
import type { CopyText } from "../../primitives/copy-button.ts";
import { createTerminalBlock, type TerminalBlockHandle } from "../../primitives/terminal-block.ts";
import type { Todo } from "../../models/session-observations.ts";
import { renderTodoResult } from "../composer/todo-dock.ts";
import { t } from "../../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotOutletController } from "../../kernel/slots.ts";
import { toolIntentMeta } from "../../models/tool-preview.ts";
import type { ConversationEntry, SessionViewController } from "../../models/session-store.ts";
import { sanitizeLinkHref, type MarkdownFiles } from "../../plugins/markdown.ts";

function terminalStatus(exitCode:unknown, signal:unknown) {
  if ((typeof signal === "number" || typeof signal === "string") && signal !== "") return t("tool.signal", {signal});
  if (exitCode === null) return t("tool.noExit");
  if (typeof exitCode === "number" && exitCode !== 0) return t("tool.exit", {code:exitCode});
}

function resolveShellCwd(workdir: string | undefined, sessionCwd: string | undefined): string | undefined {
  if (!workdir) return sessionCwd;
  if (!sessionCwd || /^([/\\]|[A-Za-z]:[/\\])/.test(workdir)) return workdir;
  const sep = sessionCwd.includes("\\") && !sessionCwd.includes("/") ? "\\" : "/";
  return `${sessionCwd.replace(/[/\\]+$/, "")}${sep}${workdir}`;
}

function firstCommandLine(command: string | undefined): string | undefined {
  const text = command?.trimStart();
  if (!text) return;
  const end = text.indexOf("\n");
  return (end < 0 ? text : text.slice(0, end)).trimEnd();
}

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

/** Exact wire result shapes emitted by `crates/rsi-agent/tools/src/lib.rs`. */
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

import {inlineImages,recordedImages,type RecordedImage} from "./inline-images.ts";

/** Build a settled result on disclosure. All content comes from the recorded call. */
function imageLabel(source:string) {
  return source.startsWith("sha256:") ? t("tool.conversationImage") : source;
}

function previewSearchImage(parent:HTMLElement, item:unknown) {
  const image = record(item);
  if (typeof image?.url !== "string") return;
  let url:URL;
  try { url = new URL(image.url); } catch { return; }
  if (!["https:","http:"].includes(url.protocol) || url.username || url.password) return;
  const doc = parent.ownerDocument;
  const row = doc.createElement("figure");
  row.className = "rsi-search-image";
  const caption = doc.createElement("figcaption");
  const alt = typeof image.alt === "string" ? image.alt : "";
  caption.textContent = alt ? alt + " · " + url.host : url.host;
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn";
  button.textContent = t("tool.loadPreview");
  button.onclick = () => {
    const img = doc.createElement("img");
    img.alt = alt;
    img.referrerPolicy = "no-referrer";
    img.onerror = () => { img.replaceWith(button); button.textContent = t("tool.retryPreview"); };
    button.replaceWith(img);
    img.src = url.href;
  };
  row.append(caption,button);
  parent.append(row);
}

export function renderToolOutput(
  doc: Document,
  entry: Pick<ConversationEntry, "toolName" | "toolMeta" | "toolResult" | "isError" | "text">,
  {gallery,baseline,onOpenSubagent,sessionCwd,onTerminal,files,commandFailed,copy,answerText}: {
    answerText?: ReturnType<typeof createUserText>;
    copy?: CopyText;
    gallery?: (parent: HTMLElement, images: RecordedImage[]) => void;
    baseline?: () => Todo[] | null | undefined;
    onOpenSubagent?: OpenSubagentFromTool;
    sessionCwd?: string;
    onTerminal?: (handle: TerminalBlockHandle) => void;
    commandFailed?: boolean;
    files?: MarkdownFiles;
  } = {},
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
  const images = recordedImages(result);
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
    case "ask_user": {
      const replies = value?.answers;
      if (entry.isError || result?.is_error || !Array.isArray(replies) || !replies.length ||
          replies.length > 3 || !replies.every(reply => typeof reply === "string")) break;
      const prompts = entry.toolMeta?.prompts;
      const list = doc.createElement("dl");
      list.className = "rsi-question-record";
      const {render} = answerText ?? createUserText();
      for (const [index, reply] of replies.entries()) {
        const label = doc.createElement("dt");
        label.textContent = prompts?.length === replies.length ? prompts[index]! : t("tool.question.answer", {number:index+1});
        const answer = doc.createElement("dd");
        render(answer, reply);
        list.append(label, answer);
      }
      body.append(list);
      break;
    }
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
      const term = createTerminalBlock(doc, {
        copy,
        command: entry.toolMeta?.command ?? "",
        cwd: resolveShellCwd(entry.toolMeta?.workdir, sessionCwd),
        stdout: typeof stdout.text === "string" ? stdout.text : undefined,
        stderr: typeof stderr.text === "string" ? stderr.text : undefined,
        failed: !!commandFailed,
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
          body.append(recordedCode(doc, diff.unified_diff, "diff"));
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
      if (value?.version !== 2 || !Array.isArray(value.sources) || value.sources.length > 10 ||
          value.operation !== (entry.toolName === "web_search" ? "search" : "fetch")) break;
      if (typeof value.request === "string" && value.request) text("strong", value.request);
      else if (typeof value.image_source === "string") text("strong",imageLabel(value.image_source));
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
        if (entry.toolName === "web_search") previewSearchImage(section,source.image);
        body.append(section);
      }
      if (value.truncated || value.omitted) text("p", t("tool.sourcesIncomplete"));
      if (value.sources.length === 0) text("p", t("tool.noSources"));
      break;
    }
    case "present": {
      const targets = collectPresentedFiles(entry);
      if (!targets) break;
      for (const file of targets.values()) {
        const path = workspacePathText(file.path);
        const relative = path && files && workspaceRelative(path, files.root);
        const row = doc.createElement("div");
        if (relative && files) {
          const open = doc.createElement("button");
          open.type = "button";
          open.dataset.action = "open-tool-file";
          open.textContent = path;
          open.onclick = () => files.open(relative);
          row.append(open);
        } else text("strong", path ?? "path_hex:" + file.path, row);
        if (file.description) text("p", file.description, row);
        body.append(row);
      }
      break;
    }
    case "todo_write": {
      if (Array.isArray(value?.todos) && !entry.isError) renderTodoResult(body, value.todos, baseline?.());
      break;
    }
    case "subagent":
    case "subagent_fork": {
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
      if (typeof value?.timedOut === "boolean" && !entry.isError && !result?.is_error) {
        text("p", t(value.timedOut ? "tool.subagent.noInput" : "tool.subagent.newInput"));
      }
      break;
    }
    case "list_subagent_models": {
      if (!Array.isArray(value?.models) || entry.isError || result?.is_error) break;
      const models = value.models.flatMap(raw => {
        const model = record(raw);
        return model?.deployment && model.model ? [model.deployment + " / " + model.model] : [];
      });
      text("pre", models.join("\n") || t("tool.subagent.noModels"));
      break;
    }
    case "list_agents": {
      if (!value || entry.isError || result?.is_error || !Array.isArray(value.agents)) break;
      const { root, list } = createDetailsCard(doc);
      for (const raw of value.agents) {
        const item = record(raw);
        if (!item) continue;
        const li = doc.createElement("li");
        li.className = "rsi-tool-details-item";
        const sessionId = str(item.session_id);
        const taskName = str(item.task_name) ?? t("tool.subagent.root");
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
        const openBtn = sessionId && sessionId !== value.self
          ? createOpenSubagentAction(doc, sessionId, taskName, onOpenSubagent) : null;
        if (openBtn) heading.append(openBtn);
        li.append(heading);
        const pathText = Array.isArray(item.path) ? item.path.join(" / ") : undefined;
        const fields: [string, string][] = [];
        if (sessionId && sessionId !== taskName) fields.push([t("tool.subagent.fieldId"), sessionId]);
        if (pathText && pathText !== taskName) fields.push([t("tool.subagent.fieldPath"), pathText]);
        appendDetailFields(doc, li, fields);
        list.append(li);
      }
      body.append(root);
      break;
    }
    case "send_message": {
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
      headingText.textContent = t("tool.subagent.send");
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

interface DisclosureOptions {
  owner?: SlotAuthorityHandle;
  annotation?: SlotAuthorityHandle;
  sourceTitle?: string;
  files?: MarkdownFiles;
  imageView?: SlotAuthorityHandle;
  baseline?: () => Todo[] | null | undefined;
  onOpenSubagent?: OpenSubagentFromTool;
  getCwd?: () => string | undefined;
  view?: SessionViewController;
  onInspect?: () => void;
  copy?: CopyText;
}

export function createToolDisclosure(
  doc: Document,
  entry: ConversationEntry,
  {owner,annotation,files,imageView,baseline,onOpenSubagent,getCwd,view,onInspect,sourceTitle,copy}: DisclosureOptions = {},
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
  const activity = toolActivity(name);
  const baseIcon = activityIcon(doc, activity);
  baseIcon.classList.add("rsi-tool-icon-base");
  const toggleIcon = icon(doc, "chevron-down");
  toggleIcon.classList.add("rsi-tool-icon-toggle");
  leading.append(baseIcon, toggleIcon);

  const value = record(entry.toolResult?.value);
  const phase = entry.toolPhase;
  element.dataset.phase = phase ?? "settled";
  const meta = entry.toolMeta;
  const intentSeq = view && entry.intentSeq;
  const hasProgramSource = name === "run_code" && intentSeq !== undefined;
  let titleText = name === "bash" ? t("tool.bash") : name === "pwsh" ? "PowerShell"
    : name === "web_search" || name === "web_fetch" || name === "write" || name === "apply_patch" || activity === "office"
      ? t("tool." + name) : t("tool.activity." + activity);
  const file = activity === "office" ? meta?.path
    : activity === "read" || name === "write" || name === "edit" ? str(value?.path) ?? meta?.path : undefined;
  const relative = file && files ? workspaceRelative(file, files.root) : undefined;
  const url = meta?.url && sanitizeLinkHref(meta.url);
  let summaryText = meta?.description ?? (isShellTool ? firstCommandLine(meta?.command)
    : relative ?? file ?? meta?.pattern ?? meta?.query ?? (meta?.imageSource ? imageLabel(meta.imageSource) : undefined) ?? meta?.url ?? (activity === "call" ? name : undefined));

  if (name === "ask_user" && !phase && !entry.isError && !entry.toolResult?.is_error && Array.isArray(value?.answers)) {
    titleText = t("tool.question.reply");
  } else if (name === "present") {
    const targets = collectPresentedFiles(entry);
    if (targets) summaryText = Array.from(targets.keys(), path => workspacePathText(path) ?? "path_hex:" + path).join(", ");
  } else if (sourceTitle && hasProgramSource && !phase) {
    titleText = sourceTitle;
    summaryText = undefined;
  } else if (name === "subagent" || name === "subagent_fork") {
    titleText = t(name === "subagent" ? "tool.subagent.spawn" : "tool.subagent.fork");
    summaryText = entry.toolMeta?.taskName ?? lastPathSegment(value?.path) ?? str(value?.session_id);
  } else if (name === "wait_agent") {
    titleText = value?.timedOut === true ? t("tool.subagent.waitTimedOut")
      : value?.timedOut === false ? t("tool.subagent.waitChanged")
      : t("tool.subagent.wait");
  } else if (name === "list_subagent_models") {
    titleText = t("tool.subagent.models");
  } else if (name === "list_agents") {
    titleText = t("tool.subagent.list");
    if (Array.isArray(value?.agents)) {
      const root = value.agents.some(row => record(row)?.parent_session_id === null);
      summaryText = t("tool.subagent.listCount", { count: value.agents.length - (root ? 1 : 0) });
    }
  } else if (name === "send_message") {
    titleText = t("tool.subagent.send");
    summaryText = entry.toolMeta?.target;
  } else if (name === "interrupt_agent") {
    titleText = t("tool.subagent.interrupt");
    summaryText = entry.toolMeta?.target;
  }

  const titleEl = doc.createElement("span");
  titleEl.className = "rsi-process-title";
  titleEl.textContent = titleText;
  summary.append(leading, titleEl);

  if (name === "file_read") {
    const content = entry.toolResult?.content;
    const first = Array.isArray(content) ? content[0] : undefined;
    if (first?.type === "text" && typeof first.text === "string" && first.text.startsWith('File "')) {
      const end = first.text.indexOf("\n");
      if (end > 0) summaryText = first.text.slice(0,end);
    }
  }
  let summaryDetailEl: HTMLElement | undefined;
  function addSummary(text: string | undefined) {
    if (!text) return;
    const sep = doc.createElement("span");
    sep.className = "rsi-process-sep";
    sep.setAttribute("aria-hidden","true");
    const label = doc.createElement("bdi");
    label.textContent = label.title = text;
    if (relative && files) {
      const action = doc.createElement("button");
      action.type = "button";
      action.dataset.action = "open-tool-file";
      action.append(label);
      action.onclick = event => {
        event.preventDefault();
        event.stopPropagation();
        files.open(relative, typeof value?.shown_start === "number" ? value.shown_start : undefined);
      };
      summaryDetailEl = action;
    } else if (url && /^https?:/i.test(url)) {
      const link = doc.createElement("a");
      link.href = url;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      link.onclick = event => event.stopPropagation();
      link.append(label);
      summaryDetailEl = link;
    } else summaryDetailEl = label;
    if (phase === "preparing" && summaryDetailEl !== label) summaryDetailEl.ariaDisabled = "false";
    summaryDetailEl.className = "rsi-process-summary";
    titleEl.after(sep, summaryDetailEl);
  }
  addSummary(summaryText);
  if (phase) {
    const state = doc.createElement("span");
    state.className = "rsi-tool-phase";
    state.textContent = phase === "running" && activity === "question" ? t("tool.question.waiting") : t("tool." + phase);
    summary.append(state);
    if (phase === "preparing") {
      summary.setAttribute("aria-disabled","true");
      summary.tabIndex = -1;
      summary.onclick = event => event.preventDefault();
    }
  }
  const status = isShellTool && !phase && !meta?.background && value && value.status !== "promoted" &&
      !value.job_id && !value.spill && !entry.toolResult?.spill
    ? terminalStatus(value.exit_code, value.signal) : undefined;
  if (status) {
    const badge = doc.createElement("span");
    badge.className = "rsi-exit-code";
    badge.textContent = status;
    summary.append(badge);
  } else if (entry.isError && !sourceTitle && !entry.review?.startsWith("AUTO_REVIEW_")) {
    const fail = doc.createElement("span");
    fail.className = "rsi-process-summary is-error";
    fail.textContent = t("tool.failed");
    summary.append(fail);
  }
  element.append(summary);
  const seat = sourceTitle ? undefined : toolSeat(doc,entry,summary,annotation,phase ? undefined : onInspect);
  const inspect = seat?.button;
  const thumbnails = view && recordedImages(entry.toolResult);
  let disposeImages:(()=>void) | undefined;
  const root = seat || thumbnails ? doc.createElement("div") : element;
  if (!seat && thumbnails) root.append(element);
  if (seat) {
    root.className = "rsi-disclosure-header";
    summary.className = "rsi-disclosure-row";
    root.append(element,seat.element);
  }
  let body: HTMLDivElement | undefined;
  let outlet: SlotOutletController | undefined;
  let terminalHandle: TerminalBlockHandle | undefined;
  let stopOutput:(()=>void) | undefined;
  let intentFetch: AbortController | undefined;
  let source: HTMLElement | undefined;
  let mounted = false;

  function followShell(output: HTMLElement, terminal: TerminalBlockHandle, background?: boolean) {
    if (phase !== "running" || background || !view || !entry.turnId || !entry.effectId) return;
    const notice = doc.createElement("p");
    notice.className = "rsi-job-notice";
    notice.setAttribute("role","status");
    output.append(notice);
    stopOutput = observeJobOutput(view.mux, view.targetSessionId,
      {kind:"foreground",turn_id:entry.turnId,effect_id:entry.effectId}, terminal, notice);
  }

  function sync() {
    if (thumbnails && view && mounted && !element.open) disposeImages ??= inlineImages(root,view,thumbnails);
    else if (disposeImages) { disposeImages(); disposeImages = undefined; }
    if (inspect) {
      const parent = element.open ? element : seat!.element;
      if (inspect.parentNode !== parent) parent.append(inspect);
    }
    if (element.open && mounted && phase !== "preparing") {
      if (body) return;
      const output = body = doc.createElement("div");
      element.insertBefore(output, inspect ?? null);
      const cwd = getCwd?.();
      const answerText = activity === "question" && !phase ? createUserText() : undefined;
      const presentation = {
        answerText, baseline, onOpenSubagent, sessionCwd:cwd, files, copy, commandFailed:!!(status || entry.isError),
        onTerminal(handle: TerminalBlockHandle) { terminalHandle = handle; },
      };
      if (phase === "running") {
        if (isShellTool) {
          terminalHandle = createTerminalBlock(doc, {command:meta?.command ?? "", cwd:resolveShellCwd(meta?.workdir,cwd),
            running:true, copy, className:"rsi-tool-terminal"});
          output.append(terminalHandle.element);
        } else if (activity === "question") {
          for (const prompt of meta?.prompts ?? [t("tool.question.waiting")]) {
            const label = doc.createElement("p");
            label.textContent = prompt;
            output.append(label);
          }
        } else {
          output.textContent = t("tool.running");
        }
      } else if (entry.review?.startsWith("AUTO_REVIEW_")) {
        output.className = "rsi-tool-output";
        output.textContent = entry.text;
      } else if (owner) outlet = owner.mountOutlet(output, {
        entryKey: name,
        instanceId: entry.id,
        props: {toolName: entry.toolName, effectId: entry.effectId, result: entry.toolResult, text:entry.text},
        mountFallback(host) {
          let gallery: SlotOutletController | undefined;
          host.replaceChildren(renderToolOutput(doc, entry, {...presentation, gallery: imageView && ((parent, images) => {
            const container = doc.createElement("div");
            parent.append(container);
            gallery = imageView.mountOutlet(container, {
              props:{images, align:"start"},
              onSelection:(_, focused) => { if (focused) summary.focus({preventScroll:true}); },
            });
          })}));
          return () => {
            terminalHandle?.dispose();
            terminalHandle = undefined;
            answerText?.conceal();
            gallery?.dispose();
          };
        },
        onSelection:(_, focused) => { if (focused) summary.focus({preventScroll:true}); },
      });
      else {
        stopOutput = answerText?.conceal;
        output.append(renderToolOutput(doc, entry, presentation));
      }
      const needsCommand = isShellTool && terminalHandle && !meta?.command;
      const needsTask = !meta?.message && !entry.isError && !phase &&
        (name === "subagent" || name === "subagent_fork" || name === "send_message");
      if (view && intentSeq !== undefined && (needsCommand || needsTask || hasProgramSource)) {
        intentFetch = new AbortController();
        const {signal} = intentFetch;
        void view.recordedFact(intentSeq, signal).then(fact => {
          if (signal.aborted || fact.type !== "tool_intent" || fact.effect_id !== entry.effectId) return;
          const args = record(fact.arguments);
          if (!args) return;
          if (hasProgramSource && typeof args.code === "string") {
            source = recordedCode(doc,args.code,"ts");
            source.className = "rsi-program-source";
            element.insertBefore(source, output);
          } else if (needsTask && typeof args.message === "string") {
            const item = output.querySelector<HTMLElement>(".rsi-tool-details-item");
            if (item) appendDetailGroup(doc, item,
              t(name === "send_message" ? "tool.subagent.messageContent" : "tool.subagent.taskContent"), args.message);
          } else if (needsCommand && terminalHandle) {
            const shell = toolIntentMeta(name, args);
            if (!shell) return;
            if (!entry.isError && !summaryDetailEl) addSummary(firstCommandLine(shell.command));
            terminalHandle.update({
              command: shell.command ?? "",
              cwd: resolveShellCwd(shell.workdir, cwd),
              background: shell.background === true,
            });
            followShell(output, terminalHandle, shell.background);
          }
        }).catch(() => {
          if (signal.aborted) return;
          const notice = doc.createElement("p");
          notice.textContent = t("history.unavailable");
          output.append(notice);
        });
      } else if (isShellTool && terminalHandle) followShell(output, terminalHandle, meta?.background);
    } else if (body) {
      stopOutput?.();
      stopOutput = undefined;
      intentFetch?.abort();
      intentFetch = undefined;
      source?.remove();
      source = undefined;
      terminalHandle?.dispose();
      terminalHandle = undefined;
      outlet?.dispose();
      outlet = undefined;
      body.remove();
      body = undefined;
    }
  }
  element.ontoggle = sync;
  return {element, root, setMounted(value:boolean) {
    if (mounted === value) return;
    mounted = value;
    seat?.setMounted(value);
    sync();
  }};
}
