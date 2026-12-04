import { localeStore, t } from "../kernel/i18n.ts";
import { icon } from "../primitives/icon.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { HOST_PLUGIN_PAGE_SIZE, type HostPluginPage } from "../models/setup-store.ts";

function renderWorkspace(panel: HTMLElement, controller: WorkbenchController) {
  const doc = panel.ownerDocument;
  const wbSnap = controller.store.getSnapshot();
  const setupSnap = controller.setup.store.getSnapshot();
  const wsCard = doc.createElement("div");
  wsCard.className = "rsi-plugin-list";
  wsCard.dataset.section = "workspace-plugins";
  const wsHeader = doc.createElement("div");
  wsHeader.className = "rsi-card-header";
  const wsHeading = doc.createElement("strong");
  wsHeading.textContent = t("settings.plugins.workspaceHeading");
  const rescanBtn = doc.createElement("button");
  rescanBtn.type = "button";
  rescanBtn.className = "rsi-btn";
  rescanBtn.dataset.action = "rescan-workspace-plugins";
  rescanBtn.textContent = t("settings.plugins.rescan");
  rescanBtn.addEventListener("click", () => {
    void controller.refreshWorkspacePlugins();
  });
  wsHeader.append(wsHeading, rescanBtn);
  wsCard.appendChild(wsHeader);

  if (!wbSnap.workspacePluginsSupported) {
    const note = doc.createElement("p");
    note.className = "rsi-muted-note";
    note.textContent = t("settings.plugins.unsupportedLocation");
    wsCard.appendChild(note);
  } else if (wbSnap.workspacePlugins.length === 0) {
    const empty = doc.createElement("p");
    empty.className = "rsi-muted-note";
    empty.textContent = t("settings.plugins.empty");
    wsCard.appendChild(empty);
  } else {
    for (const wp of wbSnap.workspacePlugins) {
      const row = doc.createElement("div");
      row.className = "rsi-card-header";
      row.dataset.workspacePluginId = wp.plugin_id;

      const meta = doc.createElement("div");
      meta.className = "rsi-composer-group";
      const nameEl = doc.createElement("strong");
      nameEl.textContent = `${wp.title} (${wp.plugin_id})`;
      const kindBadge = doc.createElement("span");
      kindBadge.className = "rsi-surface-badge";
      kindBadge.textContent = t("plugins.kind." + wp.kind);
      const statusPill = doc.createElement("span");
      statusPill.className = wp.approval_state === "approved" ? "rsi-pill is-ok" : "rsi-pill";
      statusPill.textContent = t("plugins.approval." + wp.approval_state);
      meta.append(nameEl, kindBadge, statusPill);
      if (wp.content_sha256) {
        const shaBadge = doc.createElement("span");
        shaBadge.className = "rsi-surface-badge";
        shaBadge.textContent = `sha256:${wp.content_sha256.slice(0, 12)}`;
        shaBadge.title = wp.content_sha256;
        meta.appendChild(shaBadge);
      }
      if (wp.declared_capabilities && wp.declared_capabilities.length > 0) {
        const capBadge = doc.createElement("span");
        capBadge.className = "rsi-surface-badge";
        capBadge.textContent = wp.declared_capabilities.join(", ");
        meta.appendChild(capBadge);
      }

      const actions = doc.createElement("div");
      actions.className = "rsi-composer-group";
      if (setupSnap.allowed && wp.content_sha256 && wp.approval_state !== "invalid") {
        const sha = wp.content_sha256;
        if (wp.approval_state === "approval_required") {
          const approveBtn = doc.createElement("button");
          approveBtn.type = "button";
          approveBtn.className = "rsi-btn rsi-btn-primary";
          approveBtn.dataset.action = `approve-workspace-plugin-${wp.plugin_id}`;
          approveBtn.textContent = t("settings.plugins.approve");
          approveBtn.addEventListener("click", () => {
            void controller.setWorkspacePluginApproval(wp.plugin_id, sha, true);
          });
          actions.appendChild(approveBtn);
        } else if (wp.approval_state === "approved") {
          const disableBtn = doc.createElement("button");
          disableBtn.type = "button";
          disableBtn.className = "rsi-btn";
          disableBtn.dataset.action = `disable-workspace-plugin-${wp.plugin_id}`;
          disableBtn.textContent = t("settings.plugins.disable");
          disableBtn.addEventListener("click", () => {
            void controller.setWorkspacePluginApproval(wp.plugin_id, sha, false);
          });
          actions.appendChild(disableBtn);
        } else if (wp.approval_state === "disabled") {
          const enableBtn = doc.createElement("button");
          enableBtn.type = "button";
          enableBtn.className = "rsi-btn rsi-btn-primary";
          enableBtn.dataset.action = `enable-workspace-plugin-${wp.plugin_id}`;
          enableBtn.textContent = t("settings.plugins.enable");
          enableBtn.addEventListener("click", () => {
            void controller.setWorkspacePluginApproval(wp.plugin_id, sha, true);
          });
          actions.appendChild(enableBtn);
        }
      }
      if (
        setupSnap.allowed &&
        (wp.approval_state === "disabled" || wp.approval_state === "invalid")
      ) {
        const forgetBtn = doc.createElement("button");
        forgetBtn.type = "button";
        forgetBtn.className = "rsi-btn-ghost";
        forgetBtn.dataset.action = `forget-workspace-plugin-${wp.plugin_id}`;
        forgetBtn.textContent = t("settings.plugins.forget");
        forgetBtn.addEventListener("click", () => {
          void controller.forgetWorkspacePlugin(wp.plugin_id);
        });
        actions.appendChild(forgetBtn);
      }

      row.append(meta, actions);
      wsCard.appendChild(row);
      if (wp.diagnostic) {
        const diag = doc.createElement("div");
        diag.className = "rsi-muted-note";
        diag.textContent = wp.diagnostic;
        wsCard.appendChild(diag);
      }
    }
  }
  panel.appendChild(wsCard);
}

function renderProfile(panel: HTMLElement, controller: WorkbenchController) {
  const doc = panel.ownerDocument;
  const wbSnap = controller.store.getSnapshot();
  const leafCheckboxes = new Map<string, HTMLInputElement>();
  if (wbSnap.writableProfiles.length === 0 || !wbSnap.selectedProfile) {
    const note = doc.createElement("p");
    note.className = "rsi-muted-note";
    note.textContent = t("settings.noProfile");
    panel.appendChild(note);
  } else {
    const profileSelect = doc.createElement("select");
    profileSelect.className = "rsi-select";
    for (const prof of wbSnap.writableProfiles) {
      const opt = doc.createElement("option");
      opt.value = prof;
      opt.textContent = prof;
      opt.selected = prof === wbSnap.selectedProfile;
      profileSelect.appendChild(opt);
    }
    profileSelect.addEventListener("change", () => {
      void controller.loadProfileCatalog(profileSelect.value);
    });
    const label = doc.createElement("label");
    label.className = "rsi-field";
    label.append(t("settings.profile"), profileSelect);
    panel.append(label);

    for (const leaf of wbSnap.profileLeaves) {
      const row = doc.createElement("label");
      row.className = "rsi-leaf-toggle";
      const cb = doc.createElement("input");
      cb.type = "checkbox";
      cb.dataset.leaf = leaf.leaf;
      cb.checked = leaf.enabled;
      cb.disabled = leaf.enabled ? !leaf.canDisable : !leaf.canEnable;
      leafCheckboxes.set(leaf.leaf, cb);
      const span = doc.createElement("span");
      span.textContent = `${t("settings.leafEnable", { leaf: leaf.leaf })} (${leaf.plugin})`;
      row.append(cb, span);
      panel.appendChild(row);
    }

    if (leafCheckboxes.size > 0) {
      const applyRow = doc.createElement("div");
      applyRow.className = "rsi-modal-actions";
      const saveLeavesBtn = doc.createElement("button");
      saveLeavesBtn.type = "button";
      saveLeavesBtn.className = "rsi-btn rsi-btn-primary";
      saveLeavesBtn.dataset.action = "apply-profile-leaves";
      saveLeavesBtn.textContent = t("settings.save");
      saveLeavesBtn.addEventListener("click", () => {
        const desired: Record<string, boolean> = {};
        for (const [leaf, cb] of leafCheckboxes) {
          desired[leaf] = cb.checked;
        }
        void controller.applyProfileLeafToggles(desired);
      });
      applyRow.appendChild(saveLeavesBtn);
      panel.appendChild(applyRow);
    }
  }

}
const tabs = ["installed", "workspace", "profile"] as const;
type PluginTab = typeof tabs[number];

export function mountPluginWorkspace(container: HTMLElement, controller: WorkbenchController, close: () => void) {
  const doc = container.ownerDocument;
  const header = doc.createElement("header");
  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-btn-ghost";
  back.dataset.action = "close-plugins";
  back.append(icon(doc, "back"));
  back.addEventListener("click", close);
  const title = doc.createElement("h1");
  title.tabIndex = -1;
  title.id = "rsi-plugins-title";
  header.append(back, title);
  const bar = doc.createElement("div");
  bar.className = "rsi-plugins-tabs";
  bar.setAttribute("role", "tablist");
  bar.setAttribute("aria-labelledby", title.id);
  const notice = doc.createElement("p");
  notice.className = "rsi-plugin-notice";
  notice.setAttribute("role", "alert");
  notice.hidden = true;
  const content = doc.createElement("div");
  content.className = "rsi-plugins-content";
  container.replaceChildren(header, bar, notice, content);

  let selected: PluginTab = "installed";
  let installedPage: HostPluginPage | null = null;
  const panels = new Map<PluginTab, HTMLElement>();

  function showInventory(panel: HTMLElement, page: HostPluginPage) {
    const heading = doc.createElement("h2");
    heading.textContent = t("settings.plugins.hostInventory") + " (" + page.total + ")";
    panel.replaceChildren(heading);
    panel.dataset.section = "host-plugins";
    panel.dataset.offset = String(page.offset);
    if (!page.total) {
      const empty = doc.createElement("p");
      empty.textContent = t("plugins.empty");
      panel.append(empty);
    }
    for (const row of page.plugins) {
      const line = doc.createElement("div");
      line.className = "rsi-card-header";
      const label = doc.createElement("span");
      const plugin = row.desired_plugin ?? row.observed?.plugin;
      label.textContent = plugin && plugin !== row.instance ? row.instance + " (" + plugin + ")" : row.instance;
      const status = doc.createElement("span");
      const state = row.observed?.state ?? (row.enabled ? "unobserved" : "disabled");
      status.className = state === "active" ? "rsi-pill is-ok" : "rsi-pill";
      status.textContent = t("plugin.state." + state);
      line.append(label, status);
      panel.append(line);
    }
    const pages = doc.createElement("div");
    pages.className = "rsi-plugin-pages";
    function pageButton(label: string, offset: number) {
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-btn";
      button.textContent = t(label);
      button.addEventListener("click", () => void loadInventory(panel, offset, true));
      pages.append(button);
    }
    if (page.offset) pageButton("page.previous", Math.max(0, page.offset - HOST_PLUGIN_PAGE_SIZE));
    if (page.next_offset !== null) pageButton("page.next", page.next_offset);
    if (pages.childElementCount) panel.append(pages);
  }

  async function loadInventory(panel: HTMLElement, offset: number, moveFocus = false) {
    installedPage = null;
    delete panel.dataset.offset;
    const loading = doc.createElement("p");
    loading.setAttribute("role", "status");
    loading.textContent = t("plugin.state.loading");
    panel.replaceChildren(loading);
    if (moveFocus) panel.focus();
    try {
      const page = await controller.setup.readHostPlugins(offset);
      if (!loading.isConnected) return;
      installedPage = page;
      showInventory(panel, page);
      panel.scrollTop = 0;
    } catch (error) {
      if (!loading.isConnected) return;
      loading.setAttribute("role", "alert");
      loading.textContent = error instanceof Error ? error.message : String(error);
      const retry = doc.createElement("button");
      retry.type = "button";
      retry.className = "rsi-btn";
      retry.textContent = t("feedback.retry");
      retry.addEventListener("click", () => void loadInventory(panel, offset, true));
      panel.append(retry);
    }
  }

  function select(tab: PluginTab) {
    selected = tab;
    notice.hidden = true;
    for (const button of bar.querySelectorAll<HTMLButtonElement>("button")) {
      const active = button.dataset.pluginTab === tab;
      button.setAttribute("aria-selected", String(active));
      button.tabIndex = active ? 0 : -1;
    }
    for (const [name, panel] of panels) panel.hidden = name !== tab;
    const panel = panels.get(tab)!;
    if (panel.hasChildNodes()) return;
    if (tab === "installed") void loadInventory(panel, 0);
    if (tab === "workspace") {
      renderWorkspace(panel, controller);
      void controller.refreshWorkspacePlugins();
    }
    if (tab === "profile") {
      renderProfile(panel, controller);
      void controller.loadProfileCatalog();
    }
  }

  for (const tab of tabs) {
    const button = doc.createElement("button");
    button.type = "button";
    button.dataset.pluginTab = tab;
    button.setAttribute("role", "tab");
    button.setAttribute("aria-controls", "rsi-plugins-" + tab);
    button.id = "rsi-plugins-" + tab + "-tab";
    button.addEventListener("click", () => select(tab));
    bar.append(button);
    const panel = doc.createElement("section");
    panel.tabIndex = 0;
    panel.id = "rsi-plugins-" + tab;
    panel.setAttribute("role", "tabpanel");
    panel.setAttribute("aria-labelledby", button.id);
    panels.set(tab, panel);
    content.append(panel);
  }
  bar.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229 || event.altKey || event.ctrlKey || event.metaKey) return;
    const index = tabs.indexOf(selected);
    let next: number;
    switch (event.key) {
      case "ArrowRight": next = (index + 1) % tabs.length; break;
      case "ArrowLeft": next = (index + tabs.length - 1) % tabs.length; break;
      case "Home": next = 0; break;
      case "End": next = tabs.length - 1; break;
      default: return;
    }
    event.preventDefault();
    select(tabs[next]!);
    bar.querySelector<HTMLButtonElement>('[aria-selected="true"]')?.focus();
  });

  function renderSection(tab: "workspace" | "profile", keepEdits = false) {
    const panel = panels.get(tab);
    if (!panel?.hasChildNodes()) return;
    const focus = panel.contains(doc.activeElement) ? doc.activeElement as HTMLElement : null;
    const action = focus?.dataset.action;
    const rowId = focus?.closest<HTMLElement>("[data-workspace-plugin-id]")?.dataset.workspacePluginId;
    const leaf = focus?.dataset.leaf;
    const edits = keepEdits ? Array.from(panel.querySelectorAll<HTMLInputElement>("[data-leaf]"), cb => [cb.dataset.leaf!, cb.checked] as const) : [];
    panel.replaceChildren();
    if (tab === "workspace") renderWorkspace(panel, controller);
    else renderProfile(panel, controller);
    for (const [id, checked] of edits) {
      const cb = panel.querySelector<HTMLInputElement>('[data-leaf="' + CSS.escape(id) + '"]');
      if (cb && !cb.disabled) cb.checked = checked;
    }
    if (focus) {
      const target = (action && panel.querySelector<HTMLElement>('[data-action="' + CSS.escape(action) + '"]')) ||
        (rowId && panel.querySelector<HTMLElement>('[data-workspace-plugin-id="' + CSS.escape(rowId) + '"] button')) ||
        (leaf && panel.querySelector<HTMLElement>('[data-leaf="' + CSS.escape(leaf) + '"]')) ||
        (focus.tagName === "SELECT" && panel.querySelector("select")) || panel;
      target.focus({preventScroll:true});
    }
  }

  function labels() {
    title.textContent = t("nav.plugins");
    back.setAttribute("aria-label", t("plugins.back"));
    back.title = t("plugins.back");
    for (const button of bar.querySelectorAll("button")) button.textContent = t("plugins." + button.dataset.pluginTab);
  }
  labels();
  select("installed");
  title.focus();
  let previous = controller.store.getSnapshot();
  const stopModel = controller.store.subscribe(() => {
    const next = controller.store.getSnapshot();
    if (next.workspacePlugins !== previous.workspacePlugins || next.workspacePluginsSupported !== previous.workspacePluginsSupported) renderSection("workspace");
    if (next.profileLeaves !== previous.profileLeaves || next.writableProfiles !== previous.writableProfiles || next.selectedProfile !== previous.selectedProfile) renderSection("profile");
    if (next.lastError !== previous.lastError) {
      notice.textContent = next.lastError;
      notice.hidden = !next.lastError;
    }
    previous = next;
  });
  let allowed = controller.setup.store.getSnapshot().allowed;
  const stopSetup = controller.setup.store.subscribe(() => {
    const next = controller.setup.store.getSnapshot().allowed;
    if (next !== allowed) renderSection("workspace");
    allowed = next;
  });
  const stopLocale = localeStore.subscribe(() => {
    labels();
    const installed = panels.get("installed");
    if (installedPage && installed) showInventory(installed, installedPage);
    renderSection("workspace");
    renderSection("profile", true);
  });
  return () => {
    stopModel();
    stopSetup();
    stopLocale();
    container.replaceChildren();
  };
}
