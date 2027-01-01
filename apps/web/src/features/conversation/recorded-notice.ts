import { failureCopy } from "./failure-copy.ts";
import { t } from "../../kernel/i18n.ts";
import { decodeSettledAttempt } from "../../models/model-live.ts";
import type { ContextSource, ConversationEntry, ConversationNotice, SessionViewController, WorkbenchModelState } from "../../models/session-store.ts";
import { renderSafeMarkdown } from "../../plugins/markdown.ts";
import type { AppendClock } from "../../plugins/message-clock.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";

export type NoticeReader = Pick<SessionViewController, "recordedFact"> & {
  store:{getSnapshot():Pick<WorkbenchModelState,"modelRequests">};
};

export function noticeLabel({notice, isError}:ConversationEntry) {
  if (!notice) return "";
  switch (notice.kind) {
    case "context": return t(triggers[notice.source]?.[1] ?? "history.source." + notice.source);
    case "retry": return t("history.retry", {number:notice.number, delay:notice.delay_ms / 1000});
    case "compact_command": if (isError) return t("history.compactFailed");
  }
  return t("history." + notice.kind);
}

type TextBlock = {type:string; text?:string};
function text(blocks:TextBlock[], start = 0, end = blocks.length) {
  const parts:string[] = [];
  for (let i = start; i < end; ++i) {
    const item = blocks[i]!;
    if (item.type === "text" && item.text) parts.push(item.text);
  }
  return parts.join("\n\n");
}

export function historyText(type:ConversationNotice["kind"], fact:Record<string, unknown>) {
  switch (type) {
    case "compaction":
      if (fact.type === "model_attempt_settled" && fact.purpose === "context_compaction") {
        return decodeSettledAttempt(fact.attempt).text;
      }
      break;
    case "compact_command":
      if (fact.type === "manual_compaction") return decodeSettledAttempt((fact.event as {attempt:unknown}).attempt).text;
      break;
    case "plugin_compaction": {
      if (fact.type !== "plugin_context_compacted") return;
      const {message, summary_blocks:range} = fact.checkpoint as {
        message:{content:TextBlock[]}; summary_blocks:{start:number; end:number};
      };
      return text(message.content,range.start,range.end);
    }
    case "context":
      if (fact.type === "input_message_claimed") return text(fact.content as TextBlock[]);
      if (fact.type === "step_inputs_prepared") {
        const {messages} = fact.decision as {messages:{kind:string; message:{content:TextBlock[]}}[]};
        return messages.filter(item => item.kind !== "claimed").map(item => text(item.message.content)).join("\n\n");
      }
      break;
  }
}

const triggers:Partial<Record<ContextSource, [WorkbenchIcon,string]>> = {
  application:["context-injection-outline","trigger.request"],
  continuation:["triangle-right","trigger.continuation"],
  agent:["paper-plane","trigger.agent"],
  team:["team","trigger.team"],
  completion:["agents-outline","trigger.subagent"],
  completion_failed:["agents-outline","trigger.subagentFailed"],
  completion_cancelled:["agents-outline","trigger.subagentCancelled"],
  goal:["compass","trigger.goal"],
  job:["terminal","trigger.job"],
  schedule:["clock","trigger.schedule"],
  github:["fork","trigger.github"],
  webhook:["globe","trigger.webhook"],
  plugin:["plugins","trigger.plugin"],
};

export function turnTrigger(entry:ConversationEntry) {
  return entry.notice?.kind === "context" ? triggers[entry.notice.source] : undefined;
}

export function showSource(body:HTMLElement, type:ConversationNotice["kind"], fact:Record<string,unknown>) {
  const doc = body.ownerDocument;
  if (type === "system_prompt" && fact.type === "step_prepared") {
    body.replaceChildren();
    const {sections} = fact.prompt as {sections:{producer:string; text:string}[]};
    for (const section of sections) {
      const label = doc.createElement("strong");
      label.textContent = section.producer;
      const source = doc.createElement("pre");
      source.textContent = section.text;
      body.append(label, source);
    }
    return;
  }
  const text = historyText(type,fact);
  if (!text) body.textContent = t("history.unavailable");
  else if (type === "context") {
    const source = doc.createElement("pre");
    source.textContent = text;
    body.replaceChildren(source);
  } else renderSafeMarkdown(body, text);
}

function noticeControl(doc:Document, entry:ConversationEntry, view?:NoticeReader) {
  const notice = entry.notice!;
  const seq = notice.kind === "compaction" ? notice.summary_seq : entry.factSeq;
  if (!view || !seq || (entry.isError && notice.kind !== "retry") || notice.kind === "max_tokens") {
    return doc.createElement("small");
  }
  const button = doc.createElement("button");
  button.type = "button";
  button.setAttribute("aria-expanded","false");
  let open:{read?:AbortController; body:HTMLElement} | undefined;
  button.onclick = () => {
    if (open) {
      open.read?.abort();
      open.body.remove();
      open = undefined;
      button.setAttribute("aria-expanded","false");
      return;
    }
    const body = doc.createElement("div");
    body.className = "rsi-notice-source rsi-entry-body";
    body.tabIndex = 0;
    body.textContent = t("files.loading");
    button.setAttribute("aria-expanded","true");
    button.after(body);
    if (notice.kind === "retry") {
      const failure = view.store.getSnapshot().modelRequests.findLast(request => request.settled_seq === seq)?.failure;
      body.textContent = failure?.safe_summary || t("history.unavailable");
      open = {body};
      return;
    }
    const read = new AbortController();
    open = {read, body};
    void view.recordedFact(seq,read.signal).then(fact => {
      if (!read.signal.aborted) showSource(body,notice.kind,fact);
    }).catch(() => {
      if (!read.signal.aborted) body.textContent = t("history.unavailable");
    });
  };
  return button;
}

export function renderNotice(container:HTMLElement, entry:ConversationEntry, view?:NoticeReader) {
  const notice = entry.notice!;
  const doc = container.ownerDocument;
  const node = noticeControl(doc,entry,view);
  node.className = "rsi-history-notice";
  node.dataset.notice = notice.kind;
  const leading = doc.createElement("span");
  leading.className = "rsi-process-leading";
  leading.setAttribute("aria-hidden","true");
  const glyph = entry.isError || notice.kind === "max_tokens" ? "alert"
    : notice.kind === "retry" ? "refresh-sm"
    : notice.kind === "system_prompt" ? "browse-outline"
    : notice.kind === "context" ? "context-injection-outline" : "archive";
  leading.append(icon(doc,glyph));
  const title = doc.createElement("span");
  title.className = "rsi-process-title";
  title.textContent = notice.kind === "context" ? t("history.contextInjection") : noticeLabel(entry);
  node.append(leading, title);
  if (notice.kind === "retry" && notice.cause) {
    const cause = doc.createElement("span");
    cause.className = "rsi-process-source";
    cause.textContent = failureCopy(notice.cause, true);
    node.append(cause);
  }
  if (notice.kind === "context") {
    const sep = doc.createElement("span");
    sep.className = "rsi-process-sep";
    sep.setAttribute("aria-hidden","true");
    const source = doc.createElement("span");
    source.className = "rsi-process-source";
    source.append(sep,noticeLabel(entry));
    title.append(source);
  }
  container.append(node);
}

export function renderTurnTrigger(doc:Document,entry:ConversationEntry,appendClock:AppendClock,view?:NoticeReader,existing?:HTMLElement) {
  const [glyph,key] = turnTrigger(entry)!;
  const label = t(key);
  if (existing?.querySelector(".rsi-turn-trigger-title")?.firstChild?.nodeValue === label) return existing;
  const section = doc.createElement("section");
  section.className = "rsi-turn-trigger";
  section.dataset.turnTrigger = entry.notice?.kind === "context" ? entry.notice.source : "";
  const header = noticeControl(doc,entry,view);
  header.className = "rsi-turn-trigger-head";
  const leading = doc.createElement("span");
  leading.className = "rsi-turn-trigger-icon";
  leading.setAttribute("aria-hidden","true");
  leading.append(icon(doc,glyph));
  const title = doc.createElement("span");
  title.className = "rsi-turn-trigger-title";
  title.textContent = label;
  header.append(leading,title);
  appendClock(title, entry.timestampMs);
  if (header.hasAttribute("aria-expanded")) {
    const chevron = icon(doc,"chevron-down");
    chevron.classList.add("rsi-turn-trigger-chevron");
    header.append(chevron);
  }
  section.append(header);
  return section;
}
