import { maskedLabel } from "../features/secret-mask/credential-scanner.ts";
import { t } from "../kernel/i18n.ts";
import { MuxCallError, randomHex, sha256Hex, type MuxClient } from "../kernel/mux-client.ts";
import { blockLabel, type InboxDisplay, type QueueBlock, type QueueSlot } from "../models/input-queue.ts";
import { SESSION_API, type WorkbenchModelState } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";

const encoder = new TextEncoder();
const api = "/api/v2/" + SESSION_API + "/session/";

type Receipt = {
  operation_id:string;
  slot_id:string;
  expected_message_id:string;
  request_fingerprint:string;
  control_seq:number;
  outcome:{result:"withdrawn" | "replaced" | "rejected"; message_id?:string; accepted_control_seq?:number};
};

function unknownOutcome(error: unknown) {
  return error instanceof MuxCallError && (error.kind === "outcome_unknown" ||
    (error.detail as {code?:string} | null)?.code === "queue_outcome_unknown");
}

function mutationRequest(row: QueueSlot, replacement?: string) {
  const mutation = replacement === undefined
    ? {action:"withdraw"}
    : {action:"replace", new_message_id:randomHex(), content:[{type:"text",text:replacement}]};
  return {operation_id:randomHex(), slot_id:row.slot_id, expected_message_id:row.message_id, mutation};
}

type MutationRequest = ReturnType<typeof mutationRequest>;

async function change(mux: MuxClient, target: string, input: MutationRequest) {
  let receipt: Receipt | undefined;
  try {
    const reply = await mux.call<{body:Receipt}>(api + "mutate-queue/3/mutation", {target,input});
    receipt = reply?.body;
  } catch (error) {
    if (!unknownOutcome(error)) throw error;
  }

  const digest = await sha256Hex(encoder.encode("rsi.queue-mutation.v1\0" + JSON.stringify(input)));
  function verify(value?: Receipt | null) {
    if (value?.operation_id !== input.operation_id || value.slot_id !== input.slot_id ||
        value.expected_message_id !== input.expected_message_id || value.request_fingerprint !== digest ||
        !Number.isSafeInteger(value.control_seq) || value.control_seq < 1) return;
    const outcome = value.outcome;
    if (outcome?.result === "rejected") return "rejected";
    if (input.mutation.action === "withdraw") {
      if (outcome?.result === "withdrawn" && outcome.message_id === undefined) return "applied";
    } else if (outcome?.result === "replaced" && outcome.message_id === input.mutation.new_message_id &&
        outcome.accepted_control_seq && Number.isSafeInteger(outcome.accepted_control_seq) &&
        outcome.accepted_control_seq > 0 && outcome.accepted_control_seq < value.control_seq) return "applied";
  }
  const result = verify(receipt);
  if (result) return result;
  try {
    const reply = await mux.call<{body:Receipt|null}>(api + "queue-mutation-status/1/read", {target,input:input.operation_id});
    return verify(reply?.body) ?? "unknown";
  } catch {
    return "unknown";
  }
}

type Rescue = (target: string, value: string) => void;

let nextList = 0;
export function createInputQueue(doc: Document, mux: MuxClient, attach: (region: HTMLElement) => () => void,
  focusPrompt: () => void, rescue: Rescue) {
  let view: ReturnType<typeof mount> | undefined;
  function mount(target: string) {
    const region = doc.createElement("section");
    region.className = "rsi-input-queue";
    region.setAttribute("aria-label", t("queue.waiting"));
    const header = doc.createElement("header");
    const title = doc.createElement("strong");
    title.setAttribute("role", "status");
    const toggle = doc.createElement("button");
    toggle.type = "button";
    toggle.dataset.action = "queue.toggle";
    toggle.className = "rsi-btn-ghost";
    const count = doc.createElement("span");
    toggle.append(icon(doc,"clock"), count, icon(doc,"chevron-down"));
    const list = doc.createElement("ul");
    list.id = "rsi-queue-items-" + ++nextList;
    toggle.setAttribute("aria-controls", list.id);
    header.append(toggle, title);
    region.append(header, list);
    const release = attach(region);
    let inbox: InboxDisplay;
    let expanded = false;
    let editor: {row: QueueSlot; retire(): void; localize():void} | undefined;
    const rows = new Map<string, {button: HTMLButtonElement; row: QueueSlot}>();
    toggle.onclick = () => { expanded = !expanded; renderRows(); };

    function restoreFocus(slot: string) {
      const button = rows.get(slot)?.button ?? list.querySelector<HTMLButtonElement>("button:enabled");
      if (button && !list.hidden) button.focus();
      else if (!toggle.hidden) toggle.focus();
      else focusPrompt();
    }

    function open(row: QueueSlot, button: HTMLButtonElement) {
      if (editor || !button.isConnected) return;
      const field = doc.createElement("div");
      field.className = "rsi-queue-editor";
      const text = doc.createElement("textarea");
      text.className = "rsi-input";
      text.rows = 2;
      text.readOnly = true;
      const status = doc.createElement("div");
      status.setAttribute("role", "status");
      let message = "queue.loading";
      const actions = doc.createElement("footer");
      function action(id: string, run: () => void) {
        const el = doc.createElement("button");
        el.type = "button";
        el.dataset.action = id;
        el.className = "rsi-btn";
        el.onclick = run;
        actions.append(el);
        return el;
      }
      const withdraw = action("queue.withdraw", () => void submit());
      const cancel = action("common.cancel", () => close(false));
      const save = action("queue.save", () => void submit(text.value));
      let retry: MutationRequest | undefined;
      let editable = false;
      function localize() {
        text.setAttribute("aria-label", t("queue.message"));
        cancel.textContent = t(retry ? "queue.close" : "common.cancel");
        withdraw.textContent = t(retry?.mutation.action === "withdraw" ? "queue.retryRemove" : "queue.withdraw");
        save.textContent = t(retry?.mutation.action === "replace" ? "queue.retrySave" : "queue.save");
        if (message) status.textContent = t(message);
      }
      localize();
      save.classList.add("rsi-btn-primary");
      save.hidden = withdraw.disabled = true;
      const read = new AbortController();
      let busy = false;
      const changed = () => text.value !== text.defaultValue && Boolean(text.value.trim());
      function close(keep: boolean, retired = false) {
        if (keep && !busy && changed()) rescue(target, text.value);
        if (editor?.row !== row) return;
        read.abort();
        field.remove();
        button.hidden = false;
        editor = undefined;
        toggle.disabled = false;
        if (!retired) {
          renderRows();
          restoreFocus(row.slot_id);
        }
      }
      async function submit(replacement?: string) {
        if (busy || !field.isConnected) return;
        busy = text.readOnly = cancel.disabled = save.disabled = withdraw.disabled = true;
        text.focus();
        const input = retry ?? mutationRequest(row, replacement);
        try {
          const result = await change(mux, target, input);
          if (result === "applied") {
            busy = false;
            close(input.mutation.action === "withdraw");
            return;
          }
          retry = result === "unknown" ? input : undefined;
          message = retry ? "queue.unknown" : "queue.changed";
        } catch (error) {
          message = "";
          status.textContent = error instanceof Error ? error.message : String(error);
        }
        busy = false;
        if (!field.isConnected) return close(true);
        localize();
        cancel.disabled = false;
        withdraw.hidden = withdraw.disabled = retry?.mutation.action === "replace";
        save.hidden = !editable || retry?.mutation.action === "withdraw";
        text.readOnly = !!retry || !editable;
        save.disabled = save.hidden || !changed();
      }
      field.onkeydown = event => {
        if (event.isComposing) return;
        if (event.key === "Escape" || (event.key === "Enter" && event.target === text &&
            !event.shiftKey && !save.hidden && !save.disabled)) {
          event.preventDefault();
          event.stopPropagation();
          (event.key === "Escape" ? cancel : save).click();
        }
      };
      field.append(text, status, actions);
      editor = {row, localize, retire: () => close(true, true)};
      button.hidden = true;
      button.after(field);
      toggle.disabled = true;
      for (const other of rows.values()) other.button.disabled = true;
      text.focus();
      type Body = {accepted_control_seq:number;message:{message_id:string;content:QueueBlock[]}};
      void mux.call<{body:Body}>(api + "read-message/7/read", {target, input:{
        message_id:row.message_id, accepted_control_seq:row.accepted_control_seq,
      }}, read.signal).then(({body}) => {
        if (read.signal.aborted) return;
        if (body.message.message_id !== row.message_id || body.accepted_control_seq !== row.accepted_control_seq) {
          throw new Error(t("queue.changed"));
        }
        const blocks = body.message.content;
        editable = blocks.length === 1 && blocks[0]!.type === "text";
        text.value = text.defaultValue = blocks.map(blockLabel).join("\n");
        withdraw.disabled = false;
        text.readOnly = save.hidden = !editable;
        message = editable ? "" : "queue.mixed";
        status.textContent = message && t(message);
        text.oninput = () => { save.disabled = !changed(); };
      }).catch(error => { message = ""; status.textContent = String(error); });
    }

    let resume: ReturnType<typeof resumeButton> | undefined;
    let resumedThrough: number | undefined;
    function resumeButton() {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-btn rsi-btn-primary";
      button.dataset.action = "queue.resume";
      type Intent = {operation_id:string; expected_control_seq:number};
      let retry: Intent | undefined;
      let notice = "queue.paused";
      function localize(key = notice) {
        notice = key;
        if (notice) title.textContent = t(notice);
        button.textContent = t(retry ? "queue.retryResume" : "queue.resume");
      }
      localize();
      button.onclick = async () => {
        if (inbox.pausedAt === undefined || button.disabled || button.hidden) return;
        const input = retry ?? {operation_id:randomHex(), expected_control_seq:inbox.pausedAt};
        button.disabled = true;
        try {
          const reply = await mux.call<{body:Intent & {control_seq:number}}>(
            api + "resume-queue/1/mutation", {target,input},
          );
          if (!button.isConnected) return;
          const receipt = reply.body;
          if (receipt.operation_id !== input.operation_id || receipt.expected_control_seq !== input.expected_control_seq) {
            retry = input;
            localize("queue.unknown");
          } else {
            retry = undefined;
            if (receipt.control_seq === input.expected_control_seq + 1 && inbox.pausedAt !== undefined && inbox.pausedAt <= receipt.control_seq) {
              resumedThrough = receipt.control_seq;
              return; // The observed Control owns the UI transition.
            }
            localize("queue.newer");
          }
        } catch (error) {
          if (!button.isConnected) return;
          retry = unknownOutcome(error) ? input : undefined;
          if (!retry) title.textContent = error instanceof Error ? error.message : String(error);
          localize(retry ? "queue.unknown" : "");
        }
        button.disabled = false;
      };
      return {button, localize};
    }

    function renderRows() {
      const many = inbox.queue.length > 1;
      toggle.hidden = !many;
      list.hidden = many && !expanded && !editor;
      if (many) {
        count.textContent = t("queue.waiting") + " · " + inbox.queue.length;
        toggle.setAttribute("aria-expanded", String(!list.hidden));
      }
      if (list.hidden) {
        if (rows.size) list.replaceChildren();
        rows.clear();
        return;
      }
      let next = list.firstElementChild;
      let retained: Set<string> | undefined;
      function discardMissing() {
        while (next) {
          const id = (next.firstElementChild as HTMLElement).dataset.queueSlot!;
          if (retained?.has(id)) return;
          const stale = next;
          next = stale.nextElementSibling;
          rows.delete(id);
          stale.remove();
        }
      }
      for (const [index, row] of inbox.queue.entries()) {
        const mounted = rows.get(row.slot_id);
        const button = mounted?.button ?? doc.createElement("button");
        if (!mounted) {
          button.type = "button";
          button.className = "rsi-btn-ghost";
          button.dataset.queueSlot = row.slot_id;
          button.append(icon(doc, "clock"), doc.createElement("span"), icon(doc, "edit-sm"));
          doc.createElement("li").append(button);
        }
        const item = button.parentElement!;
        if (item !== next && next && item.parentElement === list) {
          // A claim often removes the first row. Leave the rest (including an editor) in place.
          retained ??= new Set(inbox.queue.map(slot => slot.slot_id));
          discardMissing();
        }
        if (item === next) next = next.nextElementSibling;
        else if (list.moveBefore && item.isConnected) list.moveBefore(item, next);
        else list.insertBefore(item, next);
        if (button.disabled !== !!editor) button.disabled = !!editor;
        if (mounted?.row !== row) {
          rows.set(row.slot_id, {button, row});
          if (row.accepted_control_seq) {
            button.removeAttribute("aria-disabled");
            button.removeAttribute("tabindex");
            button.onclick = () => open(row, button);
          } else {
            button.setAttribute("aria-disabled", "true");
            button.tabIndex = -1;
            button.onclick = null;
          }
          if (row.preview) button.children[1]!.textContent = maskedLabel(row.preview);
        }
        if (!row.preview) {
          const label = button.children[1]!;
          const position = t("queue.position", {number:index + 1});
          if (label.textContent !== position) label.textContent = position;
        }
      }
      discardMissing();
    }

    function render(snapshot: InboxDisplay, archived: boolean) {
      const itemsChanged = inbox?.queue !== snapshot.queue;
      inbox = snapshot;
      const focused = doc.activeElement;
      const slot = list.contains(focused)
        ? (focused as HTMLElement).dataset.queueSlot ?? editor?.row.slot_id : undefined;
      if (itemsChanged && editor && !inbox.queue.some(row => row.message_id === editor!.row.message_id)) editor.retire();
      if (editor || slot) expanded = true;
      header.hidden = inbox.queue.length === 1 && inbox.pausedAt === undefined;
      if (inbox.pausedAt === undefined) {
        resumedThrough = undefined;
        if (resume) {
          if (resume.button === focused) focusPrompt();
          resume.button.remove();
          resume = undefined;
          title.textContent = "";
        }
      } else if (!resume) {
        resume = resumeButton();
        header.append(resume.button);
      } else if (resumedThrough !== undefined && inbox.pausedAt > resumedThrough) {
        resumedThrough = undefined;
        resume.localize("queue.newer");
        resume.button.disabled = false;
      }
      if (resume) {
        if (archived && resume.button === focused) focusPrompt();
        if (resume.button.hidden !== archived) resume.button.hidden = archived;
      }
      if (!itemsChanged) return;
      renderRows();
      if (slot && !list.contains(doc.activeElement)) {
        if (editor && focused instanceof HTMLElement && focused.isConnected) focused.focus();
        else restoreFocus(slot);
      }
      if (focused === toggle && toggle.hidden) list.querySelector<HTMLButtonElement>("button:enabled")?.focus();
    }

    function dispose() {
      const inside = region.contains(doc.activeElement);
      editor?.retire();
      release();
      if (inside) focusPrompt();
    }
    function localize() {
      region.setAttribute("aria-label", t("queue.waiting"));
      editor?.localize();
      resume?.localize();
      renderRows();
    }
    return {target, render, localize, dispose};
  }

  function dispose() {
    view?.dispose();
    view = undefined;
  }
  function render({activeSessionId:target, inbox}: Pick<WorkbenchModelState,"activeSessionId" | "inbox">, archived: boolean) {
    if (target !== view?.target || !inbox.queue.length) dispose();
    if (target && inbox.queue.length) (view ??= mount(target)).render(inbox, archived);
  }
  return {render, dispose, localize: () => view?.localize()};
}
