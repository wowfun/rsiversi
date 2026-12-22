import {t} from "../kernel/i18n.ts";
import {randomHex, type MuxClient} from "../kernel/mux-client.ts";
import {UI_API} from "../kernel/wire-contracts.ts";
import type {UiViewWire} from "../models/session-store.ts";
import {renderDeclarativeViewBody} from "./session-surfaces-view.ts";

const UI = `/api/v2/${UI_API}/ui`;
interface Cursor {bundle: string; surface: string}
interface Page {entries: (Cursor & {title: string})[]; next: Cursor | null}
interface Presentation {
  reference: {application: string; target: string; contribution: string; name: string};
  epoch: string;
}
interface Item {
  selection: number;
  snapshot: {
    presentation: Presentation;
    revision: number;
    model: {standard_view: UiViewWire | null; actions: {name: string}[]};
  };
  ticket: string | null;
}

export function openServiceExtensions(root: HTMLElement, mux: MuxClient, session: string, closed: () => void) {
  const doc = root.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-service-extensions";
  const header = doc.createElement("header");
  const heading = doc.createElement("h2");
  heading.id = "rsi-service-title";
  heading.tabIndex = -1;
  heading.textContent = t("extensions.title");
  dialog.setAttribute("aria-labelledby", heading.id);
  const button = (name: string, run: () => void) => {
    const el = doc.createElement("button");
    el.type = "button";
    el.className = "rsi-btn";
    el.textContent = name;
    el.onclick = run;
    return el;
  };
  const close = button(t("settings.close"), () => dialog.close());
  const back = button(t("workspace.back"), showCatalog);
  back.hidden = true;
  header.append(back, heading, close);
  const notice = doc.createElement("p");
  notice.setAttribute("role", "status");
  const list = doc.createElement("section");
  const content = doc.createElement("fieldset");
  content.hidden = true;
  dialog.append(header, notice, list, content);
  root.append(dialog);

  const scope = {kind: "session", key: session};
  const lifetime = new AbortController();
  let stop: (() => void) | undefined;
  let selected: HTMLButtonElement | undefined;
  dialog.onclose = () => {
    lifetime.abort();
    stop?.();
    dialog.remove();
    closed();
  };
  function showCatalog() {
    stop?.();
    stop = undefined;
    content.hidden = true;
    content.replaceChildren();
    list.hidden = false;
    back.hidden = true;
    notice.textContent = "";
    heading.textContent = t("extensions.title");
    selected?.focus();
    selected = undefined;
  }

  async function load(after: Cursor | null) {
    notice.textContent = t("extensions.loading");
    try {
      const page = await mux.call<Page>(UI + "/catalog/1/read", {scope, after, maximum: 64}, lifetime.signal);
      if (!dialog.open) return;
      let first: HTMLButtonElement | undefined;
      for (const {bundle, surface, title} of page.entries) {
        const entry = button(title, () => open(entry, {bundle, surface}));
        list.append(entry);
        first ??= entry;
      }
      if (page.next) appendLoader(t("extensions.more"), page.next);
      if (!selected) {
        notice.textContent = list.childElementCount ? "" : t("extensions.empty");
        first?.focus();
      }
    } catch {
      if (!dialog.open) return;
      const retry = appendLoader(t("feedback.retry"), after);
      if (!selected) {
        notice.textContent = t("extensions.failed");
        retry.focus();
      }
    }
  }

  function appendLoader(label: string, cursor: Cursor | null) {
    const more = button(label, () => {
      more.remove();
      void load(cursor);
    });
    list.append(more);
    return more;
  }

  function open(entry: HTMLButtonElement, selection: Cursor) {
    selected = entry;
    heading.textContent = entry.textContent;
    back.hidden = false;
    list.hidden = true;
    notice.textContent = t("extensions.loading");
    back.focus();
    const application = randomHex();
    let shown: Presentation | undefined;
    let lastRevision = 0;
    let ticket: string | null;
    let status: "pending" | "unknown" | undefined;
    let unsubscribe: () => void;
    function updateForm() {
      content.disabled = status === "pending" || !ticket;
      notice.textContent = status === "unknown" ? t("extensions.unknown") :
        content.disabled ? t("extensions.pending") : "";
    }
    const unavailable = (message: string) => {
      stop?.();
      stop = undefined;
      ticket = null;
      content.hidden = true;
      content.replaceChildren();
      notice.textContent = message;
      back.focus();
    };
    const failed = () => unavailable(t("extensions.failed"));

    function display(item: Item) {
      const {presentation, revision, model} = item.snapshot;
      if (item.selection !== 0 || !Number.isSafeInteger(revision) || revision < 1 || revision < lastRevision) return failed();
      if (shown) {
        const {application, target, contribution, name} = shown.reference;
        const next = presentation.reference;
        if (shown.epoch !== presentation.epoch || application !== next.application ||
          target !== next.target || contribution !== next.contribution || name !== next.name) return failed();
      }
      const view = model.standard_view;
      if (!view) return unavailable(t("extensions.unsupported"));
      ticket = item.ticket;
      content.hidden = false;
      updateForm();
      if (revision === lastRevision) return;
      shown = presentation;
      lastRevision = revision;
      heading.textContent = view.title || entry.textContent;
      const body = renderDeclarativeViewBody(doc, view, {
        action: ({action, value}) => {
          if (!model.actions.some(declared => declared.name === action)) return;
          return fields => {
            if (!dialog.open || !ticket || !content.contains(body)) return;
            const current = ticket;
            ticket = null;
            status = "pending";
            updateForm();
            void mux.call(UI + "/invoke/1/mutation", {
              application, ticket: current, action: {presentation, revision, action},
              input: {value, fields: Object.fromEntries(fields)},
            }, lifetime.signal).catch(() => false).then(result => {
              // A revision may arrive before the reply. The observation owns both.
              if (stop !== unsubscribe) return;
              status = result === true ? undefined : "unknown";
              updateForm();
            });
          };
        },
      });
      content.replaceChildren(body);
      content.scrollTop = 0;
      (body.querySelector<HTMLElement>("input:enabled, textarea:enabled") ?? heading).focus();
    }
    try {
      unsubscribe = mux.subscribe<Item>(UI + "/observe/1/stream", {
        application, selections: [{scope, ...selection}],
      }, {onItem: display, onError: failed, onEnd: failed});
      stop = unsubscribe;
    } catch {
      failed();
    }
  }

  dialog.showModal();
  void load(null);
  return dialog;
}
