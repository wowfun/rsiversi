import { t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import type { WorkbenchController, WorkspaceLocation } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { saveWorkspace } from "./workspace-dialogs.ts";
import { slotList } from "./slot-list.ts";
import { lazyView } from "./lazy-view.ts";
import type { directoryBrowserView } from "./directory-browser.ts";

const openDirectoryBrowser = lazyView(() => import("./directory-browser.ts"));

function failureText(error: unknown): string {
  if (error instanceof MuxCallError) {
    const detail = error.detail as { message?: string } | undefined;
    if (typeof detail?.message === "string" && detail.message) return detail.message;
  }
  return error instanceof Error ? error.message : String(error);
}

export function workspaceHeaderActions(root: HTMLElement, controller: WorkbenchController,
  slots: SlotRegistry, startSession: (workspace: string) => void, choose: () => HTMLDialogElement | undefined) {
  const doc = root.ownerDocument;
  const group = doc.createElement("fieldset");
  const add = doc.createElement("button");
  add.type = "button";
  add.className = "rsi-btn";
  add.dataset.action = "add-workspace";
  add.append(icon(doc, "folder-plus"));
  add.onclick = open;
  const extras = doc.createElement("div");
  group.append(add, extras);

  function open() {
    if (group.disabled) return;
    group.disabled = true;
    const dialog = choose();
    if (!dialog) {
      group.disabled = false;
      return;
    }
    // Enable the opener before the dialog restores focus.
    dialog.addEventListener("close", () => { group.disabled = false; }, {capture:true, once:true});
  }

  function showFailure(message: string) {
    const dialog = doc.createElement("dialog");
    dialog.setAttribute("role", "alertdialog");
    dialog.setAttribute("aria-label", t("workspace.add"));
    dialog.className = "rsi-workspace-picker rsi-workspace-failure-dialog";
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
      if (doc.activeElement === doc.body) add.focus();
    };
    root.append(dialog);
    dialog.showModal();
  }

  const showActions = slotList<true>(extras, slots, "sidebar.workspaces.header.action", (item, host) =>
    slots.mountContribution(item, host, `workspace-action:${item.pluginId}:${item.id}`, isActionValid => ({
      get busy() { return group.disabled; },
      async addWorkspace(path: string) {
        if (!isActionValid() || group.disabled) return false;
        group.disabled = true;
        try {
          const workspace = await saveWorkspace(doc,isActionValid,accepted =>
            controller.registerWorkspace({kind:"local"}, path, undefined, accepted));
          if (!workspace || !isActionValid()) return false;
          startSession(workspace);
          return true;
        } catch (error) {
          if (isActionValid()) showFailure(error instanceof Error ? error.message : String(error));
          return false;
        } finally {
          group.disabled = false;
        }
      },
    }), "root"), {focusOnRemoval:() => add.focus()});

  return {
    group, add, open,
    show(visible: boolean) {
      showActions(visible ? true : undefined);
    },
  };
}

export function openWorkspacePicker(
  root: HTMLElement,
  controller: WorkbenchController,
  conversation: "recent" | "blank" | "create" | ((id: string) => void) |
    { location: WorkspaceLocation; sshName?: string; pickFolder(path: string): void },
  bridge: DesktopBridgeClient,
  slots: SlotRegistry,
  owner: SlotAuthorityHandle | undefined,
  title = t("workspace.browserTitle"),
) {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const picking = typeof conversation === "object" ? conversation : undefined;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-workspace-picker";
  dialog.setAttribute("aria-labelledby", "rsi-workspace-heading");

  // Dialog-level chrome kept visible whenever a plugin overrides `directory.browser`
  // (hidden while the built-in directory view owns its own header/footer/error region).
  const pluginHeader = doc.createElement("div");
  pluginHeader.className = "rsi-dir-header rsi-dir-plugin-header";
  const pluginHeading = doc.createElement("h2");
  pluginHeading.id = "rsi-workspace-heading";
  pluginHeading.className = "rsi-dir-title";
  pluginHeading.textContent = title;
  const pluginCancel = doc.createElement("button");
  pluginCancel.type = "button";
  pluginCancel.className = "rsi-btn";
  pluginCancel.textContent = t("common.cancel");
  pluginCancel.onclick = () => { if (!busy) dialog.close(); };
  const pluginTitleRow = doc.createElement("div");
  pluginTitleRow.className = "rsi-dir-title-row";
  pluginTitleRow.append(pluginHeading, pluginCancel);
  const pluginError = doc.createElement("p");
  pluginError.className = "rsi-dir-error";
  pluginError.setAttribute("role", "alert");
  pluginError.hidden = true;
  pluginHeader.append(pluginTitleRow, pluginError);

  const outlet = doc.createElement("fieldset");
  outlet.className = "rsi-dir-outlet";
  dialog.append(pluginHeader, outlet);
  root.append(dialog);

  let busy = false;
  let manual: ReturnType<typeof directoryBrowserView> | undefined;

  function showDialogError(message: string) {
    if (manual) {
      manual.showError(message);
    } else {
      pluginError.textContent = message;
      pluginError.hidden = !message;
    }
  }

  async function register(location: WorkspaceLocation, path: string, live: () => boolean, sshName?: string) {
    if (busy || !live()) return;
    if (typeof conversation === "object") {
      conversation.pickFolder(path);
      dialog.close();
      return;
    }
    busy = true;
    outlet.disabled = true;
    pluginCancel.disabled = true;
    manual?.render();
    manual?.abort();
    try {
      const id = await saveWorkspace(doc,live,accepted => controller.registerWorkspace(location, path, sshName, accepted));
      if (!id || !live()) return;
      if (typeof conversation === "function") conversation(id);
      else controller.selectWorkspace(id, conversation === "recent" ? "recent" : "blank");
      dialog.close();
      if (conversation === "create") await controller.startNewSession(id);
    } catch (error) {
      if (live()) showDialogError(failureText(error));
    } finally {
      busy = false;
      outlet.disabled = false;
      pluginCancel.disabled = false;
      manual?.render();
      if (live() && (doc.activeElement === doc.body || doc.activeElement === dialog)) {
        (manual?.initialFocus ?? pluginCancel).focus();
      }
    }
  }

  function flow(valid: () => boolean, placeContent?: (host: HTMLElement) => void) {
    if (!pluginError.hidden && valid()) {
      pluginError.hidden = true;
      pluginError.textContent = "";
    }
    const live = () => dialog.open && valid();
    return {
      open: true,
      title,
      placeContent,
      get busy() { return busy; },
      onPicked(path: string) { return register({ kind: "local" }, path, live); },
      onCancel() { if (live() && !busy) dialog.close(); },
      onError(message: string) { if (live() && !busy) showDialogError(message); },
    };
  }
  const focusOnRemoval = () => dialog.focus();
  function mountFallback(host: HTMLElement) {
    let placed = false;
    return slots.mountFactory("directory.browser", host, valid => flow(valid, parent => {
      if (!valid() || !dialog.open || placed) return;
      placed = true;
      let loading: HTMLElement | undefined;
      openDirectoryBrowser(({directoryBrowserView}) => {
        if (!valid() || !dialog.open) return;
        loading?.remove();
        const view = directoryBrowserView(parent, {
          dialog, title, controller, slots, bridge, picking, register, failureText,
          get busy() { return busy; },
        });
        // A source renderer can replace the outer directory factory while mounting.
        if (!valid()) return view.dispose();
        manual = view;
        const transfer = doc.activeElement === pluginCancel || doc.activeElement === dialog;
        pluginHeader.remove();
        if (transfer) view.initialFocus.focus();
      }, () => {
        if (!valid() || !dialog.open) return;
        loading?.remove();
        showDialogError(t("nav.panelLoadFailed", {name:title}));
      }, () => {
        loading = doc.createElement("p");
        loading.className = "rsi-dir-status";
        loading.setAttribute("role", "status");
        loading.textContent = t("workspace.loading");
        parent.append(loading);
      });
    }), {
      focusOnRemoval,
      releaseContent() {
        placed = false;
        if (manual) {
          manual.dispose();
          manual = undefined;
          dialog.prepend(pluginHeader);
        }
      },
    });
  }
  dialog.showModal();
  const release = owner?.mountOutlet(outlet, { mountFallback, focusOnRemoval, props: flow }).dispose ?? mountFallback(outlet);
  dialog.addEventListener("cancel", event => {
    if (busy || manual?.handleCancel()) event.preventDefault();
  });
  dialog.addEventListener("close", () => {
    release();
    dialog.remove();
    if (doc.activeElement !== doc.body) return;
    if (opener instanceof HTMLElement && root.contains(opener) && opener.checkVisibility()) {
      opener.focus();
    } else {
      if (typeof conversation !== "string") return;
      const fallback = { create: "new-session", blank: "select-blank-workspace", recent: "add-workspace" };
      root.querySelector<HTMLElement>(`[data-action="${fallback[conversation]}"]`)?.focus();
    }
  }, { once: true });
  return dialog;
}
