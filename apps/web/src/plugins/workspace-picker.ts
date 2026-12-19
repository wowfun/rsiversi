import { t } from "../kernel/i18n.ts";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import type { DirectoryListing, WorkbenchController, WorkspaceLocation } from "../models/session-store.ts";
import { icon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";

export function workspaceHeaderActions(root: HTMLElement, controller: WorkbenchController,
  slots: SlotRegistry, startSession: (workspace: string) => void, choose: () => HTMLDialogElement) {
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
    const dialog = choose();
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
          const workspace = await controller.registerWorkspace({kind:"local"}, path);
          if (!isActionValid()) return false;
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
  conversation: "recent" | "blank" | "create" | ((id: string) => void),
  bridge: DesktopBridgeClient,
  slots: SlotRegistry,
  owner: SlotAuthorityHandle | undefined,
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
  const fields = doc.createElement("fieldset");
  form.append(heading, fields, status, actions);
  dialog.append(form);
  root.append(dialog);

  let manual: ReturnType<typeof directoryForm> | undefined;
  form.onsubmit = event => {
    event.preventDefault();
    manual?.submit();
  };

  async function register(location: WorkspaceLocation, path: string, live: () => boolean) {
    if (fields.disabled || !live()) return;
    add.disabled = fields.disabled = true;
    manual?.abort();
    status.textContent = "";
    try {
      const id = await controller.registerWorkspace(location, path);
      if (!live()) return;
      if (typeof conversation === "function") conversation(id);
      else controller.selectWorkspace(id, conversation === "recent" ? "recent" : "blank");
      dialog.close();
      if (conversation === "create") await controller.startNewSession(id);
    } catch (error) {
      if (live()) status.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      add.disabled = fields.disabled = false;
    }
  }

  function directoryForm(parent: HTMLElement) {
    let pending: AbortController | undefined;
    add.hidden = false;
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
    const live = () => dialog.open && path.isConnected;
    const browser = doc.createElement("div");
    browser.className = "rsi-directory-browser";
    parent.append(field(t("workspace.location"), location), targetField, field(t("workspace.path"), path), browser);
    const selectedLocation = (): WorkspaceLocation => location.value === "ssh"
      ? { kind: "ssh", target: target.value }
      : { kind: "local" };
    function beginBrowse() {
      pending?.abort();
      pending = new AbortController();
      return pending.signal;
    }
    let clearListing: (() => void) | undefined;
    function resetBrowse() {
      pending?.abort();
      clearListing?.();
      status.textContent = "";
    }
    location.onchange = () => {
      targetField.hidden = location.value !== "ssh";
      target.required = !targetField.hidden;
      path.value = "";
      releaseBrowser();
      releaseBrowser = mountBrowser();
    };
    target.oninput = path.oninput = resetBrowse;

    let releaseNative: (() => void) | undefined;
    function mountNative(actions: HTMLElement, onPicked: (path: string) => void) {
      const label = t("workspace.pickNative");
      const nativePick = button("");
      nativePick.setAttribute("aria-label", label);
      nativePick.dataset.action = "pick-native-directory";
      actions.append(nativePick);
      return slots.mountFactory("directory.browser.native", nativePick, valid => ({
        label,
        async choose() {
          if (!valid() || !live() || fields.disabled || nativePick.disabled) return;
          const signal = beginBrowse();
          nativePick.disabled = true;
          status.textContent = "";
          try {
            const picked = await bridge.pickDirectory();
            if (valid() && !signal.aborted && picked !== null) onPicked(picked);
          } catch (error) {
            if (valid() && !signal.aborted && live()) status.textContent = error instanceof Error ? error.message : String(error);
          } finally {
            nativePick.disabled = false;
          }
        },
      }));
    }

    function source(valid: () => boolean) {
      const active = () => valid() && live() && !fields.disabled;
      function onPicked(value: string) {
        if (!active()) return;
        resetBrowse();
        path.value = value;
        path.focus({preventScroll:true});
      }
      async function listDirectory(directory: string | null, display?: (listing: DirectoryListing) => void) {
        if (!active() || (target.required && !target.reportValidity())) return;
        const signal = beginBrowse();
        try {
          const listing = await controller.browseWorkspace(selectedLocation(), directory, signal);
          if (signal.aborted || !dialog.open) return;
          display?.(listing);
          return listing;
        } catch (error) {
          if (!signal.aborted && dialog.open) {
            status.textContent = t("workspace.manual") + " " + (error instanceof Error ? error.message : String(error));
          }
        }
      }
      function placeContent(host: HTMLElement) {
        if (!valid() || clearListing) return;
        const browse = button(t("workspace.browse"));
        const back = button(t("workspace.back"));
        back.hidden = true;
        const directories = doc.createElement("div");
        directories.className = "rsi-directory-list";
        const actions = doc.createElement("div");
        actions.className = "rsi-inline-row";
        if (bridge.isDesktop && location.value === "local") {
          releaseNative = mountNative(actions, onPicked);
        }
        actions.append(browse, back);
        host.append(actions, directories);
        let current: string | null = null;
        const history: string[] = [];
        clearListing = () => {
          current = null;
          history.length = 0;
          back.hidden = true;
          directories.replaceChildren();
        };
        function list(directory: string | null, goingBack = false) {
          void listDirectory(directory, listing => {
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
          });
        }
        directories.onclick = event => {
          if (event.target instanceof HTMLButtonElement) list(event.target.value);
        };
        browse.onclick = () => list(path.value || null);
        back.onclick = () => list(history.at(-1)!, true);
      }
      return {get path() { return path.value; }, get busy() { return fields.disabled; },
        listDirectory:(directory: string | null) => listDirectory(directory), onPicked, placeContent};
    }
    function mountBrowser() {
      return slots.mountFactory(location.value === "local" ? "directory.browser.web" : "directory.browser.dialog",
        browser, source, {
          focusOnRemoval:() => path.focus(),
          releaseContent() {
            pending?.abort();
            releaseNative?.();
            releaseNative = undefined;
            clearListing = undefined;
            status.textContent = "";
          },
        });
    }
    let releaseBrowser = mountBrowser();
    return {
      abort() { pending?.abort(); },
      submit() { void register(selectedLocation(), path.value, live); },
      dispose() {
        location.onchange = target.oninput = path.oninput = null;
        releaseBrowser();
      },
    };
  }

  function flow(valid: () => boolean, placeContent?: (host: HTMLElement) => void) {
    add.hidden = true;
    status.textContent = "";
    const live = () => dialog.open && valid();
    return {
      open:true, placeContent,
      get busy() { return fields.disabled; },
      onPicked(path: string) { return register({kind:"local"}, path, live); },
      onCancel() { if (live()) dialog.close(); },
      onError(message: string) { if (live() && !fields.disabled) status.textContent = message; },
    };
  }
  const focusOnRemoval = () => cancel.focus();
  function mountFallback(host: HTMLElement) {
    return slots.mountFactory("directory.browser", host, valid => flow(valid, parent => {
      if (valid()) manual ??= directoryForm(parent);
    }), {focusOnRemoval, releaseContent() {
      manual?.dispose();
      manual = undefined;
      add.hidden = true;
    }});
  }
  const release = owner?.mountOutlet(fields, {mountFallback, focusOnRemoval, props:flow}).dispose ?? mountFallback(fields);
  dialog.addEventListener("close", () => {
    release();
    dialog.remove();
    if (doc.activeElement !== doc.body) return;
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
