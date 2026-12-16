import { t } from "../kernel/i18n.ts";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import type { WorkbenchController, WorkspaceLocation } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";

export function workspaceHeaderActions(root: HTMLElement, controller: WorkbenchController,
  bridge: DesktopBridgeClient, slots: SlotRegistry, startSession: (workspace: string) => void) {
  const doc = root.ownerDocument;
  const group = doc.createElement("fieldset");
  const add = doc.createElement("button");
  add.type = "button";
  add.className = "rsi-btn";
  add.dataset.action = "add-workspace";
  add.append(icon(doc, "plus"));
  add.onclick = open;
  const extras = doc.createElement("div");
  group.append(add, extras);

  function open() {
    if (group.disabled) return;
    const dialog = openWorkspacePicker(root, controller, "recent", bridge);
    group.disabled = true;
    // Enable the opener before the dialog restores focus.
    dialog.addEventListener("close", () => { group.disabled = false; }, {capture:true, once:true});
  }

  function showFailure(message: string) {
    const dialog = doc.createElement("dialog");
    dialog.setAttribute("role", "alertdialog");
    dialog.setAttribute("aria-label", t("workspace.add"));
    dialog.className = "rsi-workspace-picker";
    const body = doc.createElement("p");
    body.id = "rsi-workspace-failure";
    body.textContent = message;
    dialog.setAttribute("aria-describedby", body.id);
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "rsi-btn";
    close.textContent = t("settings.close");
    close.onclick = () => dialog.close();
    dialog.append(body, close);
    dialog.onclose = () => {
      dialog.remove();
      add.focus();
    };
    root.append(dialog);
    dialog.showModal();
  }

  const showActions = slotList<true>(extras, slots, "sidebar.workspaces.header.action", (item, host) => {
    let live = true;
    const dispose = slots.mountContribution(item, host, `workspace-action:${item.pluginId}:${item.id}`, {
      get busy() { return group.disabled; },
      async addWorkspace(path: string) {
        if (!live || group.disabled) return false;
        group.disabled = true;
        try {
          const workspace = await controller.registerWorkspace({kind:"local"}, path);
          if (!live) return false;
          startSession(workspace);
          return true;
        } catch (error) {
          if (live) showFailure(error instanceof Error ? error.message : String(error));
          return false;
        } finally {
          group.disabled = false;
        }
      },
    }, "root");
    return () => { live = false; dispose(); };
  }, {focusOnRemoval:() => add.focus()});

  return {
    group, open,
    show(visible: boolean) {
      if (visible) {
        add.title = t("workspace.add");
        add.setAttribute("aria-label", add.title);
      }
      showActions(visible ? true : undefined);
    },
  };
}

export function openWorkspacePicker(
  root: HTMLElement,
  controller: WorkbenchController,
  conversation: "recent" | "blank" | "create" | ((id: string) => void) = "recent",
  bridge?: DesktopBridgeClient,
) {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-workspace-picker";
  const form = doc.createElement("form");
  const heading = doc.createElement("h2");
  heading.id = "rsi-workspace-heading";
  heading.textContent = t("workspace.add");
  dialog.setAttribute("aria-labelledby", heading.id);

  function field(label: string, input: HTMLElement) {
    const row = doc.createElement("label");
    row.textContent = label;
    row.append(input);
    return row;
  }
  function button(label: string) {
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-btn";
    btn.textContent = label;
    return btn;
  }
  const location = doc.createElement("select");
  location.className = "rsi-select";
  for (const [value, label] of [["local", t("workspace.local")], ["ssh", "SSH"]] as const) {
    const option = doc.createElement("option");
    option.value = value;
    option.textContent = label;
    location.append(option);
  }
  const target = doc.createElement("input");
  target.name = "sshTarget";
  target.className = "rsi-input";
  const targetField = field(t("workspace.target"), target);
  targetField.hidden = true;
  const path = doc.createElement("input");
  path.name = "directory";
  path.className = "rsi-input";
  path.required = true;
  path.autofocus = true;
  const nativePick = button(t("workspace.pickNative"));
  nativePick.dataset.action = "pick-native-directory";
  nativePick.hidden = !bridge?.isDesktop;
  const browse = button(t("workspace.browse"));
  const back = button(t("workspace.back"));
  back.hidden = true;
  const directories = doc.createElement("div");
  directories.className = "rsi-directory-list";
  const status = doc.createElement("div");
  status.setAttribute("role", "status");
  const actions = doc.createElement("div");
  actions.className = "rsi-inline-row";
  const cancel = button(t("settings.close"));
  const add = button(t("workspace.add"));
  add.type = "submit";
  add.classList.add("rsi-btn-primary");
  cancel.addEventListener("click", () => dialog.close());
  actions.append(cancel, add);
  const browseActions = doc.createElement("div");
  browseActions.className = "rsi-inline-row";
  browseActions.append(nativePick, browse, back);
  const fields = doc.createElement("fieldset");
  fields.append(field(t("nav.workspaces"), location), targetField,
    field(t("workspace.path"), path), browseActions, directories);
  form.append(heading, fields, status, actions);
  dialog.append(form);
  root.append(dialog);

  const selectedLocation = (): WorkspaceLocation => location.value === "ssh"
    ? { kind: "ssh", target: target.value }
    : { kind: "local" };
  let pending: AbortController | undefined;
  function beginBrowse() {
    pending?.abort();
    pending = new AbortController();
    return pending.signal;
  }
  let current: string | null = null;
  const history: string[] = [];
  function resetBrowse() {
    pending?.abort();
    current = null;
    history.length = 0;
    back.hidden = true;
    directories.replaceChildren();
    status.textContent = "";
  }
  location.addEventListener("change", () => {
    targetField.hidden = location.value !== "ssh";
    target.required = !targetField.hidden;
    nativePick.hidden = !bridge?.isDesktop || location.value !== "local";
    path.value = "";
    resetBrowse();
  });
  target.addEventListener("input", resetBrowse);
  path.addEventListener("input", resetBrowse);

  nativePick.addEventListener("click", async () => {
    if (!bridge?.isDesktop || nativePick.disabled || selectedLocation().kind !== "local") return;
    const signal = beginBrowse();
    nativePick.disabled = true;
    status.textContent = "";
    try {
      const picked = await bridge.pickDirectory();
      if (signal.aborted || !dialog.open) return;
      if (picked !== null) {
        resetBrowse();
        path.value = picked;
        path.focus({ preventScroll: true });
      }
    } catch (error) {
      if (!signal.aborted && dialog.open) {
        status.textContent = error instanceof Error ? error.message : String(error);
      }
    } finally {
      if (dialog.open) nativePick.disabled = false;
    }
  });

  async function list(directory: string | null, goingBack = false) {
    if (target.required && !target.reportValidity()) return;
    const signal = beginBrowse();
    try {
      const listing = await controller.browseWorkspace(selectedLocation(), directory, signal);
      if (signal.aborted || !dialog.open) return;
      if (goingBack) history.pop();
      else if (current && current !== listing.path) history.push(current);
      current = path.value = listing.path;
      if (directories.contains(doc.activeElement) || (!history.length && doc.activeElement === back)) {
        path.focus({preventScroll:true});
      }
      back.hidden = !history.length;
      directories.replaceChildren();
      for (const entry of listing.entries) {
        const open = button(entry.name);
        open.value = entry.path;
        directories.append(open);
      }
      status.textContent = listing.truncated || listing.unrepresentable ? t("workspace.partial") : "";
    } catch (error) {
      if (!signal.aborted && dialog.open) {
        status.textContent = t("workspace.manual") + " " + (error instanceof Error ? error.message : String(error));
      }
    }
  }
  directories.addEventListener("click", event => {
    if (event.target instanceof HTMLButtonElement) void list(event.target.value);
  });
  browse.addEventListener("click", () => void list(path.value || null));
  back.addEventListener("click", () => void list(history.at(-1)!, true));
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (add.disabled) return;
    add.disabled = true;
    fields.disabled = true;
    pending?.abort();
    try {
      const id = await controller.registerWorkspace(selectedLocation(), path.value);
      if (!dialog.open) return;
      if (typeof conversation === "function") conversation(id);
      else controller.selectWorkspace(id, conversation === "recent" ? "recent" : "blank");
      dialog.close();
      if (conversation === "create") await controller.startNewSession(id);
    } catch (error) {
      status.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      add.disabled = false;
      fields.disabled = false;
    }
  });
  dialog.addEventListener("close", () => {
    pending?.abort();
    dialog.remove();
    if (opener instanceof HTMLElement && root.contains(opener) && opener.checkVisibility()) {
      opener.focus();
    } else {
      if (typeof conversation === "function") return;
      const fallback = { create: "new-session", blank: "select-blank-workspace", recent: "add-workspace" };
      root.querySelector<HTMLElement>(`[data-action="${fallback[conversation]}"]`)?.focus();
    }
  }, { once: true });
  dialog.showModal();
  return dialog;
}
