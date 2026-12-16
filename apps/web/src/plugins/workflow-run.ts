import type { OpenChildChat } from "../features/conversation/child-chat.ts";
import { renderToolOutput } from "../features/conversation/tool-output.ts";
import { t } from "../kernel/i18n.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { SESSION_API, type WorkbenchController } from "../models/session-store.ts";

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
  children: number;
  result_ref: object | null;
}

interface Fragment {
  fragment: string;
  next_offset: number | null;
}
interface WorkflowDetail {
  result: Fragment | null;
  script: Fragment | null;
  run: WorkflowRun;
  children: {ordinal:number; session_id:string; receipt:{outcome:Outcome} | null}[];
  next_children_offset: number | null;
}

export function workflowStatus(run: WorkflowRun) {
  return t("tasks." + (run.outcome?.status ?? (run.orphaned ? "orphaned"
    : run.cancelling ? "cancelling" : run.started ? "running" : "queued")));
}

export function mountWorkflowRun(host: HTMLElement, controller: WorkbenchController, target: string, runId: string,
  openChild: OpenChildChat, options: {updateSummary?: (run: WorkflowRun) => void; inlineResult?: boolean} = {}) {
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
  const sources = doc.createElement("div");
  region.append(summary, progress, children, more, sources, notice, refresh);
  host.append(region);
  let scope = new AbortController();
  let current: WorkflowRun;
  let next: number | null = null;
  let finishedDuringRead = false;
  const stop = controller.onWorkflowFinished(target, runId, () => {
    if (region.hasAttribute("aria-busy")) finishedDuringRead = true;
    else void load(0);
  });

  function read(signal: AbortSignal, children_offset: number, expected_control_seq: string | null,
    result_offset: number | null = null, script_offset: number | null = null) {
    return controller.mux.call<{body:WorkflowDetail}>(`/api/v2/${SESSION_API}/session/read-workflow/2/read`,
      {target, input:{run_id:runId, expected_control_seq, children_offset, result_offset, script_offset}}, signal);
  }

  function disclosure(kind: "result" | "script") {
    const view = doc.createElement("details");
    view.dataset.workflowPart = kind;
    const label = doc.createElement("summary");
    label.textContent = t("workflow." + kind);
    const content = doc.createElement("div");
    view.append(label, content);
    let pending: AbortController | undefined;
    view.ontoggle = () => {
      if (!view.open) {
        pending?.abort();
        view.removeAttribute("aria-busy");
        content.replaceChildren();
        return;
      }
      pending = new AbortController();
      const signal = AbortSignal.any([scope.signal, pending.signal]);
      const text = doc.createElement("pre");
      text.className = "rsi-workflow-value";
      text.tabIndex = 0;
      const status = doc.createElement("p");
      status.setAttribute("role", "status");
      const extend = doc.createElement("button");
      extend.type = "button";
      extend.className = "rsi-btn";
      extend.textContent = t("workflow.more");
      extend.hidden = true;
      content.append(status, text, extend);
      async function append(offset: number) {
        const restore = doc.activeElement === extend;
        extend.disabled = true;
        view.setAttribute("aria-busy", "true");
        status.textContent = t("files.loading");
        try {
          const {body} = await read(signal, current.children, current.control_seq,
            kind === "result" ? offset : null, kind === "script" ? offset : null);
          if (signal.aborted) return;
          const {fragment, next_offset} = body[kind]!;
          text.append(fragment);
          status.textContent = "";
          extend.hidden = next_offset === null;
          if (next_offset !== null) extend.onclick = () => void append(next_offset);
        } catch (error) {
          if (signal.aborted) return;
          status.textContent = error instanceof Error ? error.message : String(error);
          refresh.hidden = false;
        } finally {
          if (!signal.aborted) view.removeAttribute("aria-busy");
          extend.disabled = false;
          if (restore && doc.activeElement === doc.body) (extend.hidden ? text : extend).focus();
        }
      }
      void append(0);
    };
    return view;
  }

  async function load(offset: number) {
    const paging = offset > 0;
    const opener = doc.activeElement;
    let restore = opener === more ? more : opener === refresh ? refresh : null;
    more.disabled = refresh.disabled = true;
    region.setAttribute("aria-busy", "true");
    try {
      const {body} = await read(scope.signal, offset, paging ? current.control_seq : null);
      if (scope.signal.aborted) return;
      const {run} = body;
      current = run;
      if (run.outcome) {
        stop();
        finishedDuringRead = false;
      }
      if (options.updateSummary) options.updateSummary(run);
      else summary.textContent = [run.phase, workflowStatus(run)].filter(Boolean).join(" · ");
      progress.textContent = [run.progress, run.outcome?.message].filter(Boolean).join("\n");
      if (!paging) {
        if (children.contains(doc.activeElement)) restore = more;
        while (children.childElementCount > body.children.length) children.lastElementChild!.remove();
        if (!sources.hasChildNodes()) sources.append(disclosure("script"));
        if (run.result_ref && !options.inlineResult) sources.prepend(disclosure("result"));
      }
      for (const child of body.children) {
        const outcome = child.receipt?.outcome;
        const description = " · " + t("tasks." + (outcome?.status ?? "running")) +
          (outcome?.message ? " · " + outcome.message : "");
        // Child admission is append-only. Keep the same button through settlement.
        const existing = children.children[child.ordinal - 1];
        if (existing) {
          existing.lastChild!.textContent = description;
          continue;
        }
        const row = doc.createElement("li");
        const title = doc.createElement("button");
        title.type = "button";
        title.className = "rsi-workflow-child";
        title.dataset.action = "open-child-chat";
        const label = t("workflow.child", {ordinal:child.ordinal});
        title.textContent = label;
        title.title = t("childChat.openBeside");
        title.onclick = () => openChild(target, child.session_id, label);
        row.append(title, description);
        children.append(row);
      }
      next = body.next_children_offset;
      more.hidden = next === null;
      refresh.hidden = !!run.outcome;
      notice.textContent = "";
      if (paging && opener === more && doc.activeElement === doc.body) {
        children.children[offset]?.querySelector("button")?.focus();
      }
    } catch (error) {
      if (scope.signal.aborted) return;
      notice.textContent = error instanceof Error ? error.message : String(error);
      more.hidden = true;
      refresh.hidden = false;
      if (opener === more) restore = refresh;
    } finally {
      more.disabled = refresh.disabled = false;
      region.removeAttribute("aria-busy");
      if (restore && doc.activeElement === doc.body) {
        (restore.hidden ? sources.querySelector("summary") : restore)?.focus();
      }
      if (finishedDuringRead && !scope.signal.aborted) {
        finishedDuringRead = false;
        void load(0);
      }
    }
  }
  more.onclick = () => { if (next !== null) void load(next); };
  refresh.onclick = () => {
    scope.abort();
    scope = new AbortController();
    sources.replaceChildren();
    void load(0);
  };
  void load(0);
  return () => { stop(); scope.abort(); region.remove(); };
}

export function registerWorkflowRun(slots: SlotRegistry, controller: WorkbenchController, openChild: OpenChildChat) {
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
      const inlineResult = value?.value !== undefined && value.value !== null;
      const dispose = mountWorkflowRun(host, controller, context.sessionId, run.run_id, openChild, {inlineResult});
      if (inlineResult) {
        const output = host.ownerDocument.createElement("pre");
        output.className = "rsi-workflow-value";
        output.textContent = typeof value.value === "string" ? value.value : JSON.stringify(value.value, null, 2);
        host.append(output);
      }
      return dispose;
    },
  });
}
