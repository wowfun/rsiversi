import type { InspectorDocument } from "../../kernel/dockkit.ts";
import { t } from "../../kernel/i18n.ts";
import type { ConversationEntry, WorkbenchController } from "../../models/session-store.ts";
import { renderSafeMarkdown, type MarkdownFiles } from "../../plugins/markdown.ts";
import type { CopyText } from "../../primitives/copy-button.ts";

type HistoryDocument = Exclude<InspectorDocument, {type:"file"}>;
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
  const known = controller.store.getSnapshot().entries.find(row => row.factSeq === item.seq);
  if (known) render(writtenPlan(known)?.body);
  else {
    pane.textContent = t("files.loading");
    void controller.recordedFact(item.seq, read.signal)
      .then(record => render((record.result as {value:{document?:{body:string}}}).value.document?.body))
      .catch(() => render(undefined));
  }
  return {dispose:() => read.abort()};
}
