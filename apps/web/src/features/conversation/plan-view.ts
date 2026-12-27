import type { InspectorDocument } from "../../kernel/dockkit.ts";
import { t } from "../../kernel/i18n.ts";
import { decodeSettledAttempt } from "../../models/model-live.ts";
import type { ConversationEntry, WorkbenchController } from "../../models/session-store.ts";
import { renderSafeMarkdown, type MarkdownFiles } from "../../plugins/markdown.ts";
import { icon, type WorkbenchIcon } from "../../primitives/icon.ts";
import type { CopyText } from "./copy-button.ts";

export type HistoryDocument = Exclude<InspectorDocument, {type:"file"}>;
type Source = Pick<Extract<HistoryDocument,{seq:number}>,"type" | "seq">;
export type OpenHistory = (source:Source) => void;

export function writtenPlan(entry: ConversationEntry) {
  if (entry.toolName !== "plan_write" || entry.isError || !entry.factSeq) return;
  const plan = (entry.toolResult?.value as {document?:{title:string; body:string}})?.document;
  if (typeof plan?.title === "string" && typeof plan.body === "string") {
    return {seq:entry.factSeq, title:plan.title, body:plan.body};
  }
}

export function planCard(doc: Document, plan: {seq:number; title:string}, show: OpenHistory) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-plan-card";
  const label = doc.createElement("small");
  label.textContent = t("history.plan");
  const title = doc.createElement("strong");
  title.textContent = plan.title;
  button.append(label, title);
  button.onclick = () => show({type:"plan", seq:plan.seq});
  return button;
}

function contextSourceSlug(source: string): string {
  if (source === "agent_instructions") return "AGENTS.md";
  if (source === "plugin_context") return "skill-catalog";
  return source.replaceAll("_", "-");
}

function noticeIcon(type: NonNullable<ConversationEntry["notice"]>["kind"], isError?: boolean): WorkbenchIcon {
  if (isError || type === "max_tokens" || type === "retry") return "alert";
  return "context-injection-outline";
}

export function noticeLabel({notice, isError}:ConversationEntry) {
  if (!notice) return "";
  switch (notice.kind) {
    case "context": return `${t("history.contextInjection")} · ${contextSourceSlug(notice.source)}`;
    case "retry": return t("history.retry", {number:notice.number, delay:notice.delay_ms / 1000});
    case "compact_command": if (isError) return t("history.compactFailed");
  }
  return t("history." + notice.kind);
}

export function renderNotice(container: HTMLElement, entry: ConversationEntry, show?: OpenHistory) {
  const {notice, factSeq} = entry;
  if (!notice) return;
  const type = notice.kind;
  const doc = container.ownerDocument;
  const label = noticeLabel(entry);
  let node: HTMLElement;
  if (!show || !factSeq || type === "max_tokens" || type === "retry" || entry.isError) {
    node = doc.createElement("small");
  } else {
    const button = doc.createElement("button");
    const seq = notice.kind === "compaction" ? notice.summary_seq : factSeq;
    button.type = "button";
    button.onclick = () => show({type, seq});
    button.setAttribute("aria-label", t("history.preview", {title:label}));
    node = button;
  }
  node.classList.add("rsi-history-notice");
  node.dataset.notice = type;

  const leading = doc.createElement("span");
  leading.className = "rsi-process-leading";
  leading.setAttribute("aria-hidden", "true");
  leading.append(icon(doc, noticeIcon(type, entry.isError)));

  const title = doc.createElement("span");
  title.className = "rsi-process-title";
  if (notice.kind === "context" || notice.kind === "system_prompt") {
    title.textContent = t("history.contextInjection");
    const sep = doc.createElement("span");
    sep.className = "rsi-process-sep";
    sep.setAttribute("aria-hidden", "true");
    const source = doc.createElement("span");
    source.className = "rsi-process-source";
    source.textContent = notice.kind === "context" ? contextSourceSlug(notice.source) : "time-context";
    node.append(leading, title, sep, source);
  } else {
    title.textContent = label;
    node.append(leading, title);
  }
  container.append(node);
}

type TextBlock = {type:string; text?:string};
function text(blocks?: TextBlock[]) {
  return blocks?.filter(item => item.type === "text").map(item => item.text).join("\n\n");
}

export function historyText(type:HistoryDocument["type"], fact:Record<string, unknown>) {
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
      return text(message.content.slice(range.start, range.end));
    }
    case "system_prompt":
      if (fact.type === "step_prepared") {
        return (fact.prompt as {sections:{text:string}[]}).sections.map(section => section.text).join("\n\n");
      }
      break;
    case "context":
      if (fact.type === "input_message_claimed") return text(fact.content as TextBlock[]);
      if (fact.type === "step_inputs_prepared") {
        const {messages} = fact.decision as {messages:{kind:string; message:{content:TextBlock[]}}[]};
        return messages.filter(item => item.kind !== "claimed").map(item => text(item.message.content)).join("\n\n");
      }
      break;
    case "plan":
      if (fact.type === "tool_result") return (fact.result as {value:{document?:{body:string}}}).value.document?.body;
  }
}

export function mountHistoryDocument(container: HTMLElement, item: HistoryDocument,
  controller: WorkbenchController, copy:CopyText, files:MarkdownFiles) {
  const pane = container.ownerDocument.createElement("article");
  pane.className = "rsi-history-document rsi-entry-body";
  pane.tabIndex = 0;
  container.append(pane);
  if (item.type === "pending_plan") {
    renderSafeMarkdown(pane,item.text,copy);
    return {dispose:() => pane.remove()};
  }
  const read = new AbortController();
  const render = (source:string | undefined) => {
    if (read.signal.aborted) return;
    if (source) renderSafeMarkdown(pane, source, copy, files);
    else pane.textContent = t("history.unavailable");
  };
  const known = item.type === "plan" && controller.store.getSnapshot().entries.find(row => row.factSeq === item.seq);
  if (known) render(writtenPlan(known)?.body);
  else {
    pane.textContent = t("files.loading");
    void controller.recordedFact(item.seq, read.signal)
      .then(record => render(historyText(item.type, record)))
      .catch(() => render(undefined));
  }
  return {dispose:() => read.abort()};
}
