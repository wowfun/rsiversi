import { t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import type { CreatedDirectory, DirectoryListing, WorkbenchController, WorkspaceLocation } from "../models/session-store.ts";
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
  title = t("workspace.add"),
) {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-workspace-picker";
  const form = doc.createElement("form");
  const heading = doc.createElement("h2");
  heading.id = "rsi-workspace-heading";
  heading.textContent = title;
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

  function level(listing: DirectoryListing) {
    const list = doc.createElement("div");
    list.className = "rsi-directory-list";
    list.setAttribute("role", "group");
    list.setAttribute("aria-label", listing.path);
    const empty = doc.createElement("p");
    empty.className = "rsi-directory-empty";
    function folder(entry: DirectoryListing["entries"][number]) {
      const row = button("");
      row.value = entry.path;
      const label = doc.createElement("bdi");
      label.textContent = entry.name;
      row.append(icon(doc, "folder"), label);
      row.title = entry.symlink ? entry.name + " → " + entry.path : entry.name;
      return row;
    }
    const rows = listing.entries.map(folder);
    list.append(...rows, empty);
    function addFolder(name: string, path: string) {
      const entry = {name, path, hidden:name.startsWith("."), symlink:false};
      const row = folder(entry);
      let index = listing.entries.findIndex(other => other.name > name);
      if (index < 0) index = rows.length;
      list.insertBefore(row, rows[index] ?? empty);
      listing.entries.splice(index, 0, entry);
      rows.splice(index, 0, row);
    }
    function apply(showHidden: boolean, prefix = "", selection?: string) {
      let found = false;
      for (const [index, row] of rows.entries()) {
        const entry = listing.entries[index]!;
        const selected = selection === entry.path;
        const omit = !selected && ((!showHidden && entry.hidden) ||
          (!!prefix && !entry.name.toLowerCase().startsWith(prefix)));
        if (row.hidden !== omit) row.hidden = omit;
        if (selected) row.setAttribute("aria-current", "true");
        else if (row.hasAttribute("aria-current")) row.removeAttribute("aria-current");
        if (!omit) found = true;
      }
      empty.hidden = found;
      if (!found) empty.textContent = t(listing.entries.length ? "workspace.noFolders" : "files.empty");
    }
    return {listing, list, apply, addFolder};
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
      heading.textContent = targetField.hidden ? title : t("workspace.sshDirectory");
      target.required = !targetField.hidden;
      path.value = "";
      releaseBrowser();
      releaseBrowser = mountBrowser();
    };
    target.oninput = path.oninput = resetBrowse;

    let releaseNative: (() => void) | undefined;
    function mountNative(
      actions: HTMLElement,
      onPicked: (path: string) => void,
      pick: (signal: AbortSignal) => Promise<string | null>,
    ) {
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
            const picked = await pick(signal);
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
      function confirmFolder(parent: string, onCreated: (made: CreatedDirectory) => void) {
        const create = doc.createElement("dialog");
        create.className = "rsi-create-directory";
        create.setAttribute("aria-label", t("files.newFolder"));
        const form = doc.createElement("form");
        const title = doc.createElement("h3");
        title.textContent = t("files.newFolder");
        const hint = doc.createElement("p");
        hint.textContent = t("workspace.createIn",{path:parent});
        const name = doc.createElement("input");
        name.className = "rsi-input";
        name.autofocus = name.required = true;
        const failure = doc.createElement("div");
        failure.setAttribute("role","alert");
        name.oninput = () => { failure.textContent = ""; };
        const controls = doc.createElement("div");
        controls.className = "rsi-inline-row";
        const cancel = button(t("common.cancel"));
        cancel.onclick = () => create.close();
        const save = button(t("workspace.createFolder"));
        save.type = "submit";
        save.classList.add("rsi-btn-primary");
        controls.append(cancel,save);
        form.append(title,hint,field(t("workspace.folderName"), name),failure,controls);
        create.append(form);
        dialog.append(create);
        create.onclose = () => { create.remove(); };
        form.onsubmit = async event => {
          event.preventDefault();
          if (save.disabled) return;
          const value = name.value;
          if (value === "." || value === ".." || /[\\/]/.test(value)) {
            failure.textContent = t("workspace.invalidFolder");
            return;
          }
          const signal = beginBrowse();
          name.disabled = save.disabled = true;
          failure.textContent = "";
          try {
            const made = await controller.createDirectory(selectedLocation(), parent, value);
            if (signal.aborted || !active() || !create.open) return;
            create.close();
            onCreated(made);
          } catch (error) {
            if (!create.open) return;
            const detail = error instanceof MuxCallError ? error.detail as {kind?:string;message?:string} : undefined;
            failure.textContent = detail?.kind === "outcome_unknown" || error instanceof MuxCallError && error.kind === "outcome_unknown"
              ? t("workspace.creationUnknown") : detail?.kind === "invalid" ? t("workspace.invalidFolder")
              : detail?.message ?? (error instanceof Error ? error.message : String(error));
          } finally {
            name.disabled = save.disabled = false;
          }
        };
        create.showModal();
      }
      function placeContent(host: HTMLElement) {
        if (!valid() || clearListing) return;
        const browse = button(t("workspace.browse"));
        const back = button(t("workspace.back"));
        const actions = doc.createElement("div");
        actions.className = "rsi-inline-row";
        if (location.value === "local") {
          if (bridge.isDesktop) {
            releaseNative = mountNative(actions, onPicked, () => bridge.pickDirectory());
          } else {
            const probe = new AbortController();
            releaseNative = () => probe.abort();
            void controller.directoryPickerStatus({ kind: "local" }, probe.signal).then(
              info => {
                if (probe.signal.aborted || !valid() || !live() || location.value !== "local") return;
                if (info?.native_pick === true) {
                  releaseNative = mountNative(actions, onPicked, sig => controller.pickNativeDirectory(sig));
                }
              },
              () => {},
            );
          }
        }
        const filter = doc.createElement("input");
        filter.type = "search";
        filter.className = "rsi-input";
        filter.placeholder = t("workspace.filter");
        filter.setAttribute("aria-label", filter.placeholder);
        const trail = doc.createElement("nav");
        const crumbs = doc.createElement("div");
        trail.append(crumbs);
        trail.className = "rsi-directory-trail";
        trail.setAttribute("aria-label", t("workspace.path"));
        const columns = doc.createElement("div");
        columns.className = "rsi-directory-columns";
        const options = doc.createElement("div");
        options.className = "rsi-directory-footer";
        const hidden = doc.createElement("input");
        hidden.type = "checkbox";
        const newFolder = button(t("files.newFolder"));
        newFolder.prepend(icon(doc, "folder-plus"));
        options.append(newFolder, field(t("workspace.showHidden"), hidden));
        actions.append(browse, back, filter);
        host.append(actions, trail, columns, options);

        type Level = ReturnType<typeof level>;
        let parent: Level | undefined;
        let current: Level | undefined;
        columns.onclick = event => {
          const row = (event.target as Element).closest("button");
          if (!row || row.ariaCurrent) return;
          open(row.value, row.parentNode === parent?.list ? parent : current);
        };
        function applyFilter() {
          current?.apply(hidden.checked, filter.value.toLowerCase());
        }
        filter.oninput = applyFilter;
        filter.onkeydown = event => {
          if (event.key === "Enter" && !event.isComposing) {
            event.preventDefault();
            current?.list.querySelector<HTMLButtonElement>("button:not([hidden])")?.click();
          }
        };
        hidden.onchange = () => {
          parent?.apply(hidden.checked, "", current?.listing.path);
          applyFilter();
        };
        clearListing = () => {
          if (filter.hidden) return;
          dialog.querySelector<HTMLDialogElement>(".rsi-create-directory[open]")?.close();
          parent = current = undefined;
          filter.value = "";
          filter.hidden = trail.hidden = back.hidden = options.hidden = columns.hidden = true;
          crumbs.replaceChildren();
          columns.replaceChildren();
        };
        clearListing();
        function display(next: Level, previous?: Level) {
          const {listing} = next;
          if (columns.contains(doc.activeElement) || trail.contains(doc.activeElement) || doc.activeElement === back) {
            path.focus({preventScroll:true});
          }
          parent = previous;
          current = next;
          path.value = listing.path;
          filter.value = "";
          filter.hidden = trail.hidden = options.hidden = columns.hidden = false;
          let at = listing.path.startsWith("/") ? "/" : listing.path.slice(0,3);
          const parts = listing.breadcrumbs;
          crumbs.replaceChildren();
          function crumb(label: string, destination: string) {
            if (destination === listing.path) {
              const here = doc.createElement("bdi");
              here.textContent = label;
              here.title = destination;
              here.setAttribute("aria-current","location");
              crumbs.append(here);
            } else {
              const step = button(label);
              step.title = destination;
              step.onclick = () => open(destination);
              crumbs.append(step, icon(doc, "chevron-down"));
            }
          }
          crumb(at, at);
          let up = at;
          for (const part of parts) {
            up = at;
            at += (at.endsWith("/") ? "" : "/") + part;
            crumb(part, at);
          }
          back.hidden = !previous && !parts.length;
          back.onclick = () => {
            if (previous) { pending?.abort(); display(previous); }
            else open(up);
          };
          if (previous) {
            previous.apply(hidden.checked, "", listing.path);
            if (columns.firstElementChild !== previous.list) columns.replaceChildren(previous.list);
            else if (columns.childElementCount > 1) columns.lastElementChild!.remove();
          } else columns.replaceChildren();
          next.apply(hidden.checked);
          columns.append(next.list);
          status.textContent = listing.truncated || listing.unrepresentable ? t("workspace.partial") : "";
        }
        function open(value: string | null, previous?: Level) {
          void listDirectory(value, listing => display(level(listing), previous));
        }
        browse.onclick = () => open(path.value || null);
        newFolder.onclick = () => {
          const selected = current!;
          const base = selected.listing;
          confirmFolder(base.path, made => {
            path.value = made.path;
            if (made.parent === base.path) {
              selected.addFolder(made.name, made.path);
              open(made.path, selected);
            } else {
              resetBrowse();
              open(made.path);
            }
          });
        };
      }
      return {title:heading.textContent, get path() { return path.value; }, get busy() { return fields.disabled; },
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
            clearListing?.();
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
      open:true, title, placeContent,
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
