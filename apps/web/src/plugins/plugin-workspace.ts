import { tabList } from "../primitives/tab-list.ts";
import { mountPluginProfile } from "./plugin-profile.ts";
import { mountPackageMarket } from "./plugin-market.ts";
import { dismissCredentialEditors, pluginControls } from "./plugin-configuration.ts";
import { mountPluginSettings, pluginPages, type PluginPage } from "./plugin-settings.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../kernel/slots.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { HOST_PLUGIN_PAGE_SIZE, type HostPluginPage } from "../models/setup-store.ts";

export function registerPluginSettingsLink(slots: SlotRegistry, open: () => void) {
  return slots.forGeneration("rsi.plugins", "rsi.plugins").register({
    slot: "settings.navigation.action", id: "plugins", order: 15,
    render(host) {
      const doc = host.ownerDocument;
      const button = doc.createElement("button");
      button.type = "button";
      const label = doc.createTextNode(t("nav.plugins"));
      button.append(icon(doc, "plugins"), label);
      button.onclick = open;
      host.append(button);
      const stop = localeStore.subscribe(() => { label.data = t("nav.plugins"); });
      return () => { button.onclick = null; stop(); };
    },
  });
}

function renderWorkspace(panel: HTMLElement, controller: WorkbenchController) {
  const doc = panel.ownerDocument;
  const wbSnap = controller.store.getSnapshot();
  const wsCard = doc.createElement("div");
  wsCard.className = "rsi-plugin-list";
  wsCard.dataset.section = "workspace-plugins";
  const wsHeader = doc.createElement("div");
  wsHeader.className = "rsi-card-header";
  const wsHeading = doc.createElement("strong");
  wsHeading.textContent = t("settings.plugins.workspaceHeading");
  wsHeader.append(wsHeading);
  wsCard.append(wsHeader);
  panel.append(wsCard);
  if (!wbSnap.workspacePluginsSupported) {
    const note = doc.createElement("p");
    note.className = "rsi-muted-note";
    note.textContent = t("settings.plugins.unsupportedLocation");
    wsCard.append(note);
    return;
  }
  const rescanBtn = doc.createElement("button");
  rescanBtn.type = "button";
  rescanBtn.className = "rsi-btn";
  rescanBtn.dataset.action = "rescan-workspace-plugins";
  rescanBtn.textContent = t("settings.plugins.rescan");
  rescanBtn.addEventListener("click", () => {
    void controller.refreshWorkspacePlugins();
  });
  wsHeader.append(rescanBtn);

  if (wbSnap.workspacePlugins.length === 0) {
    const empty = doc.createElement("p");
    empty.className = "rsi-muted-note";
    empty.textContent = t("settings.plugins.empty");
    wsCard.appendChild(empty);
  } else {
    const setupSnap = controller.setup.store.getSnapshot();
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
}

const tabs = ["installed", "discover", "workspace", "connectors", "profile"] as const;
type PluginTab = typeof tabs[number];
const settingsIcons: Record<PluginPage, WorkbenchIcon> = {
  subagent: "fork", search: "search", loop: "restore", shell: "terminal", mcp: "plugins", diagnostics: "sliders",
};

export function mountPluginWorkspace(container: HTMLElement, controller: WorkbenchController,
    navigation: HTMLButtonElement | null, close: () => void, control?: SlotAuthorityHandle) {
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
  const intro = doc.createElement("p");
  const bar = tabList(doc, "manual");
  bar.className = "rsi-plugins-tabs";
  bar.setAttribute("aria-labelledby", title.id);
  const notice = doc.createElement("p");
  notice.className = "rsi-plugin-notice";
  notice.setAttribute("role", "alert");
  notice.hidden = true;
  const content = doc.createElement("div");
  content.className = "rsi-plugins-content";
  if (navigation) header.append(navigation);
  header.append(back, title, intro, bar);
  container.replaceChildren(header, notice, content);

  let stopProfile: (() => void) | undefined;
  let stopMarket: (() => void) | undefined;
  let stopConnectors: (() => void) | undefined;
  let stopSettings: (() => void) | undefined;
  const overview = doc.createElement("div");
  const heading = doc.createElement("h2");
  const shortcuts = doc.createElement("div");
  shortcuts.className = "rsi-plugin-shortcuts";
  const {element, button} = pluginControls(doc);
  const status = element("details", "", "rsi-plugin-status");
  const summary = element("summary");
  const toolbar = element("div", "", "rsi-inline-row");
  const refresh = button("", () => void loadInventory(installedPage?.offset ?? 0));
  const feedback = element("span", "", "rsi-muted-note");
  feedback.setAttribute("role", "status");
  toolbar.append(refresh, feedback);
  const inventory = element("div");
  inventory.tabIndex = -1;
  const pages = element("div", "", "rsi-plugin-pages rsi-inline-row");
  status.append(summary, toolbar, inventory);
  status.addEventListener("toggle", () => {
    if (status.open && !installedPage) void loadInventory(0);
  });
  const detail = doc.createElement("div");
  detail.className = "rsi-plugin-detail";
  detail.hidden = true;
  overview.append(heading, shortcuts, status);

  function showOverview() {
    stopSettings?.();
    stopSettings = undefined;
    detail.replaceChildren();
    detail.hidden = true;
    overview.hidden = false;
  }

  function openSettings(page: PluginPage) {
    if (page === "mcp") {
      select("connectors");
      panels.get("connectors")!.querySelector("h2")!.focus();
      return;
    }
    select("installed");
    stopSettings?.();
    overview.hidden = true;
    detail.hidden = false;
    panels.get("installed")!.scrollTop = 0;
    stopSettings = mountPluginSettings(detail, page, controller.mux, () => {
      showOverview();
      shortcuts.querySelector<HTMLButtonElement>('[data-settings-page="' + page + '"]')?.focus();
    }, control);
  }

  const entries = pluginPages.map(page => {
    const button = doc.createElement("button");
    button.type = "button";
    button.dataset.settingsPage = page;
    const label = doc.createElement("span");
    const hint = doc.createElement("small");
    label.id = "rsi-plugin-" + page + "-label";
    hint.id = "rsi-plugin-" + page + "-hint";
    button.setAttribute("aria-labelledby", label.id);
    button.setAttribute("aria-describedby", hint.id);
    button.append(icon(doc, settingsIcons[page]), label, hint);
    button.addEventListener("click", () => openSettings(page));
    shortcuts.append(button);
    return {page, label, hint};
  });
  let workspaceNeedsRender = false;
  let installedPage: HostPluginPage | null = null;
  const panels = new Map<PluginTab, HTMLElement>();

  function showInventory(page: HostPluginPage) {
    summary.textContent = t("settings.plugins.hostInventory") + " (" + page.total + ")";
    inventory.replaceChildren();
    inventory.dataset.section = "host-plugins";
    inventory.dataset.offset = String(page.offset);
    if (!page.plugins.length) inventory.append(element("p", t(page.total ? "plugins.emptyPage" : "plugins.empty")));
    for (const row of page.plugins) {
      const line = element("div", "", "rsi-card-header");
      const plugin = row.desired_plugin ?? row.observed?.plugin;
      const name = plugin && plugin !== row.instance ? row.instance + " (" + plugin + ")" : row.instance;
      const state = row.observed?.state ?? (row.enabled ? "unobserved" : "disabled");
      line.append(element("span", name), element("span", t("plugin.state." + state),
        state === "active" ? "rsi-pill is-ok" : "rsi-pill"));
      inventory.append(line);
    }
    pages.replaceChildren();
    if (page.offset) pages.append(button(t("page.previous"),
      () => void loadInventory(Math.max(0, page.offset - HOST_PLUGIN_PAGE_SIZE))));
    const next = page.next_offset;
    if (next !== null) pages.append(button(t("page.next"), () => void loadInventory(next)));
    if (pages.childElementCount) inventory.append(pages);
  }

  let inventoryMessage = "";
  function showMessage(key: string) {
    inventoryMessage = key;
    feedback.textContent = key ? t(key) : "";
    for (const control of status.querySelectorAll("button")) {
      control.ariaDisabled = key === "plugin.state.loading" ? "true" : null;
    }
  }

  async function loadInventory(offset: number) {
    if (inventoryMessage === "plugin.state.loading") return;
    const controls = installedPage && installedPage.offset !== offset ? pages : toolbar;
    if (feedback.parentNode !== controls) controls.append(feedback);
    showMessage("plugin.state.loading");
    let page: HostPluginPage;
    try {
      page = await controller.setup.readHostPlugins(offset);
    } catch {
      showMessage(installedPage ? "plugins.stale" : "plugins.readFailed");
      return;
    }
    if (!status.isConnected) return;
    const moveFocus = pages.contains(doc.activeElement);
    installedPage = page;
    showInventory(page);
    showMessage("");
    if (moveFocus) {
      inventory.focus();
      inventory.scrollIntoView({block: "start"});
    }
  }

  function select(tab: PluginTab) {
    notice.hidden = true;
    if (tab !== "installed" && !detail.hidden) dismissCredentialEditors(detail);
    const connectors = panels.get("connectors")!;
    if (tab !== "connectors" && stopConnectors && !connectors.querySelector("form")) {
      stopConnectors();
      stopConnectors = undefined;
      connectors.replaceChildren();
    }
    for (const button of bar.querySelectorAll<HTMLButtonElement>("button")) {
      const active = button.dataset.pluginTab === tab;
      button.setAttribute("aria-selected", String(active));
      button.tabIndex = active ? 0 : -1;
    }
    for (const [name, panel] of panels) panel.hidden = name !== tab;
    const panel = panels.get(tab)!;
    if (panel.hasChildNodes()) {
      if (tab === "workspace" && workspaceNeedsRender) updateWorkspace();
      return;
    }
    if (tab === "installed") panel.append(overview, detail);
    if (tab === "discover") stopMarket = mountPackageMarket(panel, controller.mux);
    if (tab === "connectors") {
      const servers = doc.createElement("div");
      servers.className = "rsi-plugin-detail";
      panel.append(servers);
      stopConnectors = mountPluginSettings(servers, "mcp", controller.mux);
    }
    if (tab === "workspace") {
      renderWorkspace(panel, controller);
      void controller.refreshWorkspacePlugins();
    }
    if (tab === "profile") stopProfile = mountPluginProfile(panel, controller.setup);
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

  function updateWorkspace() {
    const panel = panels.get("workspace");
    if (!panel?.hasChildNodes()) return;
    workspaceNeedsRender = panel.hidden === true;
    if (workspaceNeedsRender) return;
    const focus = panel.contains(doc.activeElement) ? doc.activeElement as HTMLElement : null;
    const action = focus?.dataset.action;
    const rowId = focus?.closest<HTMLElement>("[data-workspace-plugin-id]")?.dataset.workspacePluginId;
    panel.replaceChildren();
    renderWorkspace(panel, controller);
    if (focus) {
      const target = (action && panel.querySelector<HTMLElement>('[data-action="' + CSS.escape(action) + '"]')) ||
        (rowId && panel.querySelector<HTMLElement>('[data-workspace-plugin-id="' + CSS.escape(rowId) + '"] button')) ||
        panel;
      target.focus({preventScroll:true});
    }
  }

  function labels() {
    title.textContent = t("nav.plugins");
    intro.textContent = t("plugins.intro");
    if (navigation) {
      navigation.title = t("nav.toggle");
      navigation.setAttribute("aria-label", navigation.title);
    }
    back.setAttribute("aria-label", t("plugins.back"));
    back.title = t("plugins.back");
    heading.textContent = t("pluginSettings.title");
    summary.textContent = t("settings.plugins.hostInventory");
    refresh.textContent = t("tasks.refresh");
    for (const {page, label, hint} of entries) {
      label.textContent = t("pluginSettings." + page);
      hint.textContent = t("pluginSettings." + page + ".summary");
    }
    for (const button of bar.querySelectorAll("button")) button.textContent = t("plugins." + button.dataset.pluginTab);
  }
  labels();
  select("installed");
  title.focus();
  let previous = controller.store.getSnapshot();
  const stopModel = controller.store.subscribe(() => {
    const next = controller.store.getSnapshot();
    if (next.workspacePlugins !== previous.workspacePlugins || next.workspacePluginsSupported !== previous.workspacePluginsSupported) updateWorkspace();
    if (next.lastError !== previous.lastError) {
      notice.textContent = next.lastError;
      notice.hidden = !next.lastError;
    }
    previous = next;
  });
  let allowed = controller.setup.store.getSnapshot().allowed;
  const stopSetup = controller.setup.store.subscribe(() => {
    const next = controller.setup.store.getSnapshot().allowed;
    if (next !== allowed) updateWorkspace();
    allowed = next;
  });
  const stopLocale = localeStore.subscribe(() => {
    labels();
    if (installedPage) showInventory(installedPage);
    toolbar.append(feedback);
    showMessage(inventoryMessage);
    updateWorkspace();
  });
  return {
    showInstalled() { showOverview(); select("installed"); },
    showProfile: () => select("profile"),
    dispose() {
      stopModel();
      stopSetup();
      stopProfile?.();
      stopMarket?.();
      stopConnectors?.();
      stopSettings?.();
      stopLocale();
      container.replaceChildren();
    },
  };
}
