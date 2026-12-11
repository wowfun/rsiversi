import type { OpenChildChat } from "../features/conversation/child-chat.ts";
import { renderToolOutput } from "../features/conversation/tool-output.ts";
import { t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { SESSION_API } from "../models/session-store.ts";

interface Outcome {
  status: "completed" | "cancelled" | "interrupted" | "failed";
  message?: string;
}
export interface WorkflowRun {
  run_id: string;
  session_id: string;
  phase: string | null;
  progress: string | null;
  outcome: Outcome | null;
  started: boolean;
  orphaned: boolean;
  cancelling: boolean;
  control_seq: string;
}

interface WorkflowDetail {
  run: WorkflowRun;
  children: {ordinal:number; session_id:string; receipt:{outcome:Outcome} | null}[];
  next_children_offset: number | null;
}

export function workflowStatus(run: WorkflowRun) {
  return t("tasks." + (run.outcome?.status ?? (run.orphaned ? "orphaned"
    : run.cancelling ? "cancelling" : run.started ? "running" : "queued")));
}

export function mountWorkflowRun(host: HTMLElement, mux: MuxClient, target: string, runId: string,
  openChild: OpenChildChat, updateSummary?: (run: WorkflowRun) => void) {
  const doc = host.ownerDocument;
  const region = doc.createElement("div");
  region.className = "rsi-workflow-detail";
  const summary = doc.createElement("p");
  const progress = doc.createElement("p");
  const children = doc.createElement("ol");
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const more = doc.createElement("button");
  const refresh = doc.createElement("button");
  for (const button of [more, refresh]) {
    button.type = "button";
    button.className = "rsi-btn";
    button.hidden = true;
  }
  more.textContent = t("workflow.moreChildren");
  refresh.textContent = t("tasks.refresh");
  region.append(summary, progress, children, notice, more, refresh);
  host.append(region);
  const scope = new AbortController();
  let revision: string | null = null;
  let next: number | null = null;

  async function load(offset: number) {
    const paging = offset > 0;
    const opener = doc.activeElement;
    more.disabled = refresh.disabled = true;
    region.setAttribute("aria-busy", "true");
    try {
      const {body} = await mux.call<{body:WorkflowDetail}>(
        `/api/v2/${SESSION_API}/session/read-workflow/2/read`,
        {target, input:{run_id:runId, expected_control_seq:paging ? revision : null, children_offset:offset,
          result_offset:null, script_offset:null}}, scope.signal);
      if (scope.signal.aborted) return;
      const {run} = body;
      if (updateSummary) updateSummary(run);
      else summary.textContent = [run.phase, workflowStatus(run)].filter(Boolean).join(" · ");
      progress.textContent = [run.progress, run.outcome?.message].filter(Boolean).join("\n");
      if (!paging) children.replaceChildren();
      for (const child of body.children) {
        const row = doc.createElement("li");
        const title = doc.createElement("button");
        title.type = "button";
        title.className = "rsi-workflow-child";
        title.dataset.action = "open-child-chat";
        title.textContent = t("workflow.child", {ordinal:child.ordinal});
        title.title = t("childChat.openBeside");
        title.onclick = () => openChild(target, child.session_id, t("workflow.child", {ordinal:child.ordinal}));
        const id = doc.createElement("bdi");
        id.textContent = child.session_id;
        const outcome = child.receipt?.outcome;
        row.append(title, " · ", t("tasks." + (outcome?.status ?? "running")), id);
        if (outcome?.message) row.append(outcome.message);
        children.append(row);
      }
      revision = run.control_seq;
      next = body.next_children_offset;
      more.hidden = next === null;
      refresh.hidden = !!run.outcome;
      notice.textContent = "";
      if (paging && opener === more) {
        const first = children.children[offset] as HTMLElement | undefined;
        if (first) { first.tabIndex = -1; first.focus(); }
      }
    } catch (error) {
      if (scope.signal.aborted) return;
      notice.textContent = error instanceof Error ? error.message : String(error);
      more.hidden = true;
      refresh.hidden = false;
      if (opener === more) { refresh.disabled = false; refresh.focus(); }
    } finally {
      more.disabled = refresh.disabled = false;
      region.removeAttribute("aria-busy");
    }
  }
  more.onclick = () => { if (next !== null) void load(next); };
  refresh.onclick = () => void load(0);
  void load(0);
  return () => { scope.abort(); region.remove(); };
}

export function registerWorkflowRun(slots: SlotRegistry, mux: MuxClient, openChild: OpenChildChat) {
  return slots.forGeneration("rsi.workflow", "rsi.workflow").register({
    slot:"tool.call.toolview", id:"workflow", key:"run_workflow", order:100,
    render(host, context) {
      const result = context.props?.result as Record<string, unknown> | undefined;
      const value = result?.value as {run?:{session_id?:string; run_id?:string}; value?:unknown} | undefined;
      const run = value?.run;
      if (!context.sessionId || run?.session_id !== context.sessionId || typeof run.run_id !== "string" || !run.run_id) {
        host.append(renderToolOutput(host.ownerDocument, {toolName:"run_workflow", toolResult:result,
          text:String(context.props?.text ?? "")}));
        return;
      }
      const dispose = mountWorkflowRun(host, mux, context.sessionId, run.run_id, openChild);
      if (value?.value !== undefined && value.value !== null) {
        const output = host.ownerDocument.createElement("pre");
        output.className = "rsi-workflow-value";
        output.textContent = typeof value.value === "string" ? value.value : JSON.stringify(value.value, null, 2);
        host.append(output);
      }
      return dispose;
    },
  });
}
