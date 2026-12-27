import { t } from "../kernel/i18n.ts";
import { MuxCallError, randomHex, sha256Hex, type MuxClient } from "../kernel/mux-client.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { blockLabel, type InputQueue, type QueueBlock, type QueueSlot } from "../models/input-queue.ts";
import { SESSION_API } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";

const encoder = new TextEncoder();
const api = "/api/v2/" + SESSION_API + "/session/";

type Receipt = {
  operation_id:string;
  slot_id:string;
  expected_message_id:string;
  request_fingerprint:string;
  outcome:{result:"withdrawn" | "replaced" | "rejected"; message_id?:string};
};

function unknownOutcome(error: unknown) {
  return error instanceof MuxCallError && (error.kind === "outcome_unknown" ||
    (error.detail as {code?:string} | null)?.code === "queue_outcome_unknown");
}

async function change(mux: MuxClient, target: string, row: QueueSlot, replacement?: string) {
  const mutation = replacement === undefined
    ? {action:"withdraw"}
    : {action:"replace", new_message_id:randomHex(), content:[{type:"text",text:replacement}]};
  const input = {operation_id:randomHex(), slot_id:row.slot_id, expected_message_id:row.message_id, mutation};
  let receipt: Receipt | null;
  try {
    const reply = await mux.call<{body:Receipt}>(api + "mutate-queue/3/mutation", {target,input});
    receipt = reply.body;
  } catch (error) {
    if (!unknownOutcome(error)) throw error;
    const reply = await mux.call<{body:Receipt|null}>(api + "queue-mutation-status/1/read", {target,input:input.operation_id});
    receipt = reply.body;
  }
  if (!receipt || receipt.operation_id !== input.operation_id || receipt.slot_id !== row.slot_id ||
      receipt.expected_message_id !== row.message_id || receipt.request_fingerprint !==
        await sha256Hex(encoder.encode("rsi.queue-mutation.v1\0" + JSON.stringify(input)))) {
    throw new Error(t("queue.unknown"));
  }
  const outcome = receipt.outcome;
  if (outcome.result === "rejected") throw new Error(t("queue.changed"));
  if (outcome.result !== (replacement === undefined ? "withdrawn" : "replaced") ||
      outcome.message_id !== mutation.new_message_id) throw new Error(t("queue.unknown"));
}

export function createInputQueue(doc: Document, mux: MuxClient, slots: SlotRegistry, focusPrompt: () => void) {
  let release: (() => void) | undefined;
  let region: HTMLElement | undefined;
  let editor: HTMLDialogElement | undefined;
  let session: string | null;
  function restoreFocus(slot: string) {
    const button = region?.querySelector<HTMLButtonElement>('[data-queue-slot="' + CSS.escape(slot) + '"]')
      ?? region?.querySelector("button:not([aria-disabled])");
    if (button) button.focus();
    else focusPrompt();
  }
  function reset() {
    editor?.close();
    if (region?.contains(doc.activeElement) || editor?.isConnected) focusPrompt();
    editor = undefined;
    release?.();
    release = region = undefined;
    resumedThrough = undefined;
  }
  function open(row: QueueSlot, target: string) {
    const dialog = doc.createElement("dialog");
    editor = dialog;
    dialog.className = "rsi-modal-form rsi-queue-dialog";
    const heading = doc.createElement("h2");
    heading.id = "rsi-queue-title";
    heading.textContent = t("queue.message");
    dialog.setAttribute("aria-labelledby", heading.id);
    const text = doc.createElement("textarea");
    text.className = "rsi-input";
    text.rows = 5;
    text.readOnly = true;
    text.setAttribute("aria-label", heading.textContent);
    const status = doc.createElement("p");
    status.setAttribute("role", "status");
    status.textContent = t("queue.loading");
    const actions = doc.createElement("footer");
    function button(id: string, run: () => void) {
      const el = doc.createElement("button");
      el.type = "button";
      el.dataset.action = id;
      el.className = "rsi-btn";
      el.textContent = t(id);
      el.onclick = run;
      actions.append(el);
      return el;
    }
    const withdraw = button("queue.withdraw", () => void submit());
    withdraw.disabled = true;
    button("common.cancel", () => dialog.close());
    const save = button("queue.save", () => void submit(text.value));
    save.classList.add("rsi-btn-primary");
    save.hidden = true;
    const read = new AbortController();
    dialog.append(heading, text, status, actions);
    dialog.onclose = () => {
      read.abort();
      dialog.remove();
      if (editor === dialog) {
        editor = undefined;
        restoreFocus(row.slot_id);
      }
    };
    doc.body.append(dialog);
    dialog.showModal();
    function failed(error: unknown) {
      status.textContent = error instanceof Error ? error.message : String(error);
    }
    async function submit(replacement?: string) {
      text.readOnly = true;
      text.focus();
      save.disabled = withdraw.disabled = true;
      try {
        await change(mux, target, row, replacement);
        dialog.close();
      } catch (error) {
        failed(error);
        withdraw.disabled = false;
        text.readOnly = Boolean(save.hidden);
        save.disabled = !text.value.trim();
      }
    }
    type Body = {accepted_control_seq:number;message:{message_id:string;content:QueueBlock[]}};
    void mux.call<{body:Body}>(api + "read-message/7/read", {target, input:{
      message_id:row.message_id, accepted_control_seq:row.accepted_control_seq,
    }}, read.signal).then(({body}) => {
      if (body.message.message_id !== row.message_id || body.accepted_control_seq !== row.accepted_control_seq) {
        throw new Error(t("queue.changed"));
      }
      const blocks = body.message.content;
      const editable = blocks.length === 1 && blocks[0]!.type === "text";
      text.value = blocks.map(blockLabel).join("\n");
      withdraw.disabled = false;
      text.readOnly = save.hidden = !editable;
      status.textContent = editable ? "" : t("queue.mixed");
      text.oninput = () => { save.disabled = !text.value.trim() || text.value === text.defaultValue; };
      text.defaultValue = text.value;
      save.disabled = true;
    }).catch(failed);
  }

  let resumeAt: number | undefined;
  let resumedThrough: number | undefined;
  function resumeButton(title: Element, target: string) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.dataset.action = "queue.resume";
    button.textContent = t("queue.resume");
    type Intent = {operation_id:string; expected_control_seq:number};
    let retry: Intent | undefined;
    button.onclick = async () => {
      if (resumeAt === undefined || button.disabled) return;
      const input = retry ?? {operation_id:randomHex(), expected_control_seq:resumeAt};
      button.disabled = true;
      try {
        const reply = await mux.call<{body:Intent & {control_seq:number}}>(
          api + "resume-queue/1/mutation", {target,input},
        );
        if (!button.isConnected) return;
        const receipt = reply.body;
        if (receipt.operation_id !== input.operation_id || receipt.expected_control_seq !== input.expected_control_seq) {
          retry = input;
          title.textContent = t("queue.unknown");
        } else {
          retry = undefined;
          if (receipt.control_seq === input.expected_control_seq + 1 && resumeAt <= receipt.control_seq) {
            resumedThrough = receipt.control_seq;
            return; // The observed Control owns the UI transition.
          }
          title.textContent = t("queue.newer");
        }
      } catch (error) {
        if (!button.isConnected) return;
        retry = unknownOutcome(error) ? input : undefined;
        title.textContent = retry ? t("queue.unknown") : error instanceof Error ? error.message : String(error);
      }
      button.disabled = false;
      button.textContent = t(retry ? "queue.retryResume" : "queue.resume");
    };
    return button;
  }

  function render(target: string | null, queue: InputQueue) {
    if (session !== target || !queue.items.length) reset();
    session = target;
    if (!target || !queue.items.length) return;
    if (!region) {
      region = doc.createElement("section");
      region.className = "rsi-input-queue";
      const header = doc.createElement("header");
      const title = doc.createElement("strong");
      title.setAttribute("role", "status");
      header.append(title);
      region.append(header);
      release = slots.register({pluginId:"workbench", id:"queue", slot:"conversation.input.dock", order:10,
        render(host) { host.append(region!); }});
    }
    const header = region.firstElementChild!;
    const title = header.firstElementChild!;
    const resume = title.nextElementSibling as HTMLButtonElement | null;
    resumeAt = queue.pausedAt;
    if (resumeAt === undefined) {
      resumedThrough = undefined;
      if (resume === doc.activeElement) focusPrompt();
      resume?.remove();
      title.textContent = t("queue.waiting");
    } else if (!resume) {
      title.textContent = t("queue.paused");
      header.append(resumeButton(title, target));
    } else if (resumedThrough !== undefined && resumeAt > resumedThrough) {
      // A restored snapshot may skip straight to the next Stop.
      resumedThrough = undefined;
      title.textContent = t("queue.newer");
      resume.textContent = t("queue.resume");
      resume.disabled = false;
    }
    const focused = (doc.activeElement as HTMLElement | null)?.dataset?.queueSlot;
    for (const [i, row] of queue.items.entries()) {
      let button = region.children[i + 1] as HTMLButtonElement | undefined;
      if (!button) {
        button = doc.createElement("button");
        button.className = "rsi-btn-ghost";
        button.type = "button";
        button.append(icon(doc, "clock"), doc.createElement("span"), icon(doc, "edit-sm"));
        region.append(button);
      }
      button.dataset.queueSlot = row.slot_id;
      if (row.accepted_control_seq) {
        button.removeAttribute("aria-disabled");
        button.removeAttribute("tabindex");
        button.onclick = () => open(row, target);
      } else {
        button.setAttribute("aria-disabled", "true");
        button.tabIndex = -1;
        button.onclick = null;
      }
      const label = button.children[1]!;
      const preview = row.preview || t("queue.position", {number:i + 1});
      if (label.textContent !== preview) label.textContent = preview;
    }
    while (region.children.length > queue.items.length + 1) region.lastElementChild!.remove();
    if (focused && (doc.activeElement as HTMLElement).dataset.queueSlot !== focused) restoreFocus(focused);
  }
  return {render, dispose:reset};
}
