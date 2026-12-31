import type { PluginDestination } from "../kernel/module-loader.ts";
import { pluginControls } from "./plugin-controls.ts";
import { tabList } from "../primitives/tab-list.ts";
import { moveMenuFocus } from "../primitives/menu-navigation.ts";
import { mountPluginProfile } from "./plugin-profile.ts";
import { capabilityCards, mountPluginEnhancements } from "./plugin-enhancements.ts";
import { focusPluginDetail, mountPluginConfig, mountPluginDetail } from "./plugin-detail.ts";
import type { Server } from "../models/mcp-servers.ts";
import { mountMcpSettings } from "./plugin-mcp.ts";
import { mountPackageMarket } from "./plugin-market.ts";
import { mountPluginSettings, pageArtwork, type PluginPage } from "./plugin-settings.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { slotList } from "./slot-list.ts";
import { connectorArtwork, pluginArtwork, pluginsEmpty } from "./plugin-artwork.ts";
import { icon, type Illustration, type WorkbenchIcon } from "../primitives/icon.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { createStore } from "../kernel/store.ts";
import { SETTINGS_API, type Configuration } from "../models/setup-store.ts";
import { HOST_PLUGIN_PAGE_SIZE, readHostPlugins, type HostPluginPage } from "../models/plugin-catalog.ts";

const MINE_WIDTH_MIN = 228;
const MINE_WIDTH_MAX = 320;
const BUILTIN_PAGES = ["subagent", "search", "loop", "shell", "titles"] as const;
const auxiliaryArtwork = {
  enhancements: "role-sparkle",
  "custom-indexes": pluginArtwork.customIndexes,
  workspace: pluginArtwork.workspace,
  profile: "file",
} as const;

function renderWorkspace(panel: HTMLElement, controller: WorkbenchController, signal: AbortSignal) {
  const {element} = pluginControls(panel.ownerDocument);
  const {workspacePlugins, workspacePluginsSupported} = controller.store.getSnapshot();
  const card = element("div", "", "rsi-plugin-list");
  card.dataset.section = "workspace-plugins";
  const header = element("div", "", "rsi-card-header");
  header.append(element("strong", t("settings.plugins.workspaceHeading")));
  card.append(header);
  panel.replaceChildren(card);
  if (!workspacePluginsSupported) {
    card.append(element("p", t("settings.plugins.unsupportedLocation"), "rsi-muted-note"));
    return;
  }

  function action(name: string, label: string, run: () => void, style = "rsi-btn") {
    const button = element("button", t("settings.plugins." + label), style);
    button.type = "button";
    button.dataset.action = name;
    button.addEventListener("click", run, {signal});
    return button;
  }

  header.append(action("rescan-workspace-plugins", "rescan", () => void controller.refreshWorkspacePlugins()));
  if (!workspacePlugins.length) {
    card.append(element("p", t("settings.plugins.empty"), "rsi-muted-note"));
    return;
  }
  const {allowed} = controller.setup.store.getSnapshot();
  for (const plugin of workspacePlugins) {
    const {plugin_id:id, approval_state:state, content_sha256:sha} = plugin;
    const row = element("div", "", "rsi-card-header");
    row.dataset.workspacePluginId = id;
    const meta = element("div", "", "rsi-composer-group");
    meta.append(
      element("strong", plugin.title + " (" + id + ")"),
      element("span", t("plugins.kind." + plugin.kind), "rsi-surface-badge"),
      element("span", t("plugins.approval." + state), state === "approved" ? "rsi-pill is-ok" : "rsi-pill"),
    );
    if (sha) {
      const hash = element("span", "sha256:" + sha.slice(0, 12), "rsi-surface-badge");
      hash.title = sha;
      meta.append(hash);
    }
    if (plugin.declared_capabilities?.length) {
      meta.append(element("span", plugin.declared_capabilities.join(", "), "rsi-surface-badge"));
    }

    const actions = element("div", "", "rsi-composer-group");
    if (allowed && sha && state !== "invalid") {
      const verb = state === "approved" ? "disable" : state === "disabled" ? "enable" : "approve";
      actions.append(action(verb + "-workspace-plugin-" + id, verb,
        () => void controller.setWorkspacePluginApproval(id, sha, state !== "approved"),
        state === "approved" ? "rsi-btn" : "rsi-btn rsi-btn-primary"));
    }
    if (allowed && (state === "disabled" || state === "invalid")) {
      actions.append(action("forget-workspace-plugin-" + id, "forget",
        () => void controller.forgetWorkspacePlugin(id), "rsi-btn-ghost"));
    }
    row.append(meta, actions);
    card.append(row);
    if (plugin.diagnostic) card.append(element("div", plugin.diagnostic, "rsi-muted-note"));
  }
}

type HostInstance = HostPluginPage["plugins"][number];

function instanceState(row: HostInstance) {
  return row.observed?.state ?? (row.enabled ? "unobserved" : "disabled");
}

function moduleOf(row: HostInstance) {
  return row.desired_plugin ?? row.observed?.plugin;
}

const topTabs = ["installed", "discover"] as const;
const subViews = ["features", "connectors", "workspace", "profile", "enhancements"] as const;
type TopPluginTab = typeof topTabs[number] | RegisteredSlotContribution;
type SubPluginView = typeof subViews[number];

export function mountPluginWorkspace(container: HTMLElement, controller: WorkbenchController,
    navigation: HTMLElement | null, close: () => void, slots: SlotRegistry,
    handles: InstalledWorkbenchComposition["handles"]) {
  const doc = container.ownerDocument;
  const screen = doc.createElement("div");
  screen.dataset.pluginPanel = "true";
  const lifetime = new AbortController();
  const {signal} = lifetime;
  const {element, button, requestButton} = pluginControls(doc);

  // 52px sticky header bar
  const header = doc.createElement("header");
  const headLeft = doc.createElement("div");
  headLeft.className = "rsi-plugins-head-left";
  const title = doc.createElement("h1");
  title.tabIndex = -1;
  title.id = "rsi-plugins-title";
  title.style.position = "absolute";
  title.style.width = "1px";
  title.style.height = "1px";
  title.style.overflow = "hidden";
  title.style.clipPath = "inset(50%)";
  const bar = tabList(doc, "manual");
  bar.className = "rsi-plugins-tabs";
  bar.setAttribute("aria-labelledby", title.id);
  if (navigation) headLeft.append(navigation);
  headLeft.append(title, bar);

  const headActions = doc.createElement("div");
  headActions.className = "rsi-plugins-toolbar";
  const topRefresh = doc.createElement("button");
  topRefresh.type = "button";
  topRefresh.className = "rsi-btn rsi-plugins-refresh";
  topRefresh.dataset.action = "refresh-plugins";
  const topRefreshLabel = doc.createElement("span");
  topRefresh.append(icon(doc, "refresh-sm"), topRefreshLabel);

  const addGroup = doc.createElement("div");
  addGroup.className = "rsi-plugins-add-group";
  const addBtn = doc.createElement("button");
  addBtn.type = "button";
  addBtn.className = "rsi-btn rsi-btn-primary rsi-plugins-add-btn";
  addBtn.dataset.action = "add-plugin";
  const addBtnLabel = doc.createElement("span");
  addBtn.append(icon(doc, "plus-sm"), addBtnLabel);
  const addCaret = doc.createElement("button");
  addCaret.type = "button";
  addCaret.className = "rsi-btn rsi-btn-primary rsi-plugins-add-caret";
  addCaret.dataset.action = "add-plugin-options";
  addCaret.append(icon(doc, "chevron-down"));
  const addMenu = doc.createElement("div");
  addMenu.className = "rsi-plugins-add-menu";
  addMenu.popover = "auto";
  addBtn.addEventListener("click",()=>void openDiscover(),{signal});
  addCaret.popoverTargetElement = addMenu;
  addCaret.addEventListener("keydown", event => {
    if (event.key !== "ArrowDown") return;
    event.preventDefault();
    addMenu.showPopover();
  }, {signal});
  addMenu.addEventListener("keydown", moveMenuFocus, {signal});
  const installThirdPartyBtn = doc.createElement("button");
  installThirdPartyBtn.type = "button";
  installThirdPartyBtn.autofocus = true;
  installThirdPartyBtn.className = "rsi-plugins-add-item";
  const installThirdPartyTitle = doc.createElement("strong");
  const installThirdPartyDesc = doc.createElement("small");
  installThirdPartyBtn.append(installThirdPartyTitle, installThirdPartyDesc);
  installThirdPartyBtn.addEventListener("click", () => {
    addMenu.hidePopover();
    void openDiscover(true);
  }, {signal});
  const addConnector = button("",()=>{addMenu.hidePopover();void openNewServer();},"rsi-plugins-add-item");
  addMenu.append(installThirdPartyBtn, addConnector);
  addGroup.append(addBtn, addCaret, addMenu);

  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-btn-ghost rsi-plugins-close";
  back.dataset.action = "close-plugins";
  back.append(icon(doc, "close"));
  back.addEventListener("click", close, {signal});
  headActions.append(topRefresh, addGroup, back);

  const notice = doc.createElement("p");
  notice.className = "rsi-plugin-notice";
  notice.setAttribute("role", "alert");
  notice.hidden = true;
  const content = doc.createElement("div");
  content.className = "rsi-plugins-content";
  header.append(headLeft, headActions);
  screen.append(header, notice, content);
  container.replaceChildren(screen);

  let stopProfile: (() => void) | undefined;
  let enhancements: ReturnType<typeof mountPluginEnhancements> | undefined;
  let market: ReturnType<typeof mountPackageMarket> | undefined;
  let connectors: ReturnType<typeof mountMcpSettings> | undefined;
  let settings: {entry: HTMLButtonElement; dispose(): void; dismiss?(): void} | undefined;
  let activeSubView: SubPluginView | undefined;

  // Left rail (`MyPluginsWorkspace`: 228..320px resizable rail)
  let mineWidth = MINE_WIDTH_MIN;
  let connectorsEnabled = controller.preferences.store.getSnapshot().connectors_enabled === true;
  let customIndexesEnabled = controller.preferences.store.getSnapshot().custom_plugin_indexes === true;

  const rail = element("nav", "", "rsi-mine-rail");
  const searchWrap = element("div", "", "rsi-mine-search-wrap");
  const field = element("div", "", "rsi-list-search rsi-mine-search");
  const searchLabel = element("label");
  const filter = element("input");
  filter.type = "search";
  const clearSearch = button("", () => { clearFilter(); filter.focus(); }, "rsi-btn-ghost");
  clearSearch.append(icon(doc, "close"));
  searchLabel.append(icon(doc, "search-sm"), filter);
  field.append(searchLabel, clearSearch);
  searchWrap.append(field);

  const groupsScroll = element("div", "", "rsi-mine-groups");

  // 1) Installed contributed items group (hidden when empty)
  const installedGroup = element("div", "", "rsi-mine-group");
  installedGroup.dataset.mineGroup = "installed";
  installedGroup.hidden = true;
  const installedGroupHead = element("div", "", "rsi-mine-group-header");
  const extensions = element("h2");
  extensions.id = "rsi-plugin-extensions-heading";
  installedGroupHead.append(extensions);
  const contributed = element("div", "", "rsi-plugin-shortcuts");
  contributed.setAttribute("role", "group");
  contributed.setAttribute("aria-labelledby", extensions.id);
  installedGroup.append(installedGroupHead, contributed);

  // 2) Built-in group
  const builtinGroup = element("div", "", "rsi-mine-group");
  builtinGroup.dataset.mineGroup = "builtin";
  const builtinHead = element("div", "", "rsi-mine-group-header");
  const heading = element("h2");
  heading.id = "rsi-plugin-settings-heading";
  builtinHead.append(heading);
  builtinGroup.append(builtinHead);

  // 3) Connectors group (shown when Connectors switch is enabled)
  const connectorsGroup = element("div", "", "rsi-mine-group");
  connectorsGroup.dataset.mineGroup = "connectors";
  connectorsGroup.hidden = !connectorsEnabled;
  const connectorsGroupHead = element("div", "", "rsi-mine-group-header");
  const connectorsGroupTitle = element("h2");
  const addMcpServerBtn = element("button", "", "rsi-mine-group-action");
  addMcpServerBtn.type = "button";
  addMcpServerBtn.dataset.action = "add-mcp-server";
  addMcpServerBtn.append(icon(doc, "plus-sm"));
  addMcpServerBtn.addEventListener("click", () => void openNewServer(), {signal});
  connectorsGroupHead.append(connectorsGroupTitle, addMcpServerBtn);
  connectorsGroup.append(connectorsGroupHead);

  // 4) Experimental group
  const experimentalGroup = element("div", "", "rsi-mine-group");
  experimentalGroup.dataset.mineGroup = "experimental";
  const experimentalHead = element("div", "", "rsi-mine-group-header");
  const experimentalTitle = element("h2");
  experimentalHead.append(experimentalTitle);
  const experimentalMain = element("div", "", "rsi-mine-entries");
  const experimentalExtras = element("div", "", "rsi-mine-entries");
  experimentalExtras.id = "rsi-more-experiments";
  experimentalGroup.append(experimentalHead, experimentalMain, experimentalExtras);

  const empty = element("p", "", "rsi-muted-note");
  empty.setAttribute("role", "status");
  empty.hidden = true;

  function addEntry(parent: HTMLElement, artwork: WorkbenchIcon | Illustration, title = "") {
    const row = element("span", "", "rsi-mine-entry-row");
    const entry = element("button", "", "rsi-mine-entry-btn");
    entry.type = "button";
    const tile = element("span", "", "rsi-mine-entry-icon");
    const label = element("span", title, "rsi-mine-entry-label");
    tile.append(icon(doc, artwork));
    const arrow = icon(doc, "chevron-right");
    arrow.classList.add("rsi-mine-entry-chevron");
    entry.append(tile, label, arrow);
    row.append(entry);
    parent.append(row);
    return {row, button:entry, label};
  }

  function createSettingsRow(page: PluginPage, parent: HTMLElement) {
    const {button:btn, label} = addEntry(parent, pageArtwork[page]);
    btn.dataset.settingsPage = page;
    if (page === "mcp") btn.dataset.pluginTab = "connectors";
    const hint = element("small");
    label.id = "rsi-plugin-" + page + "-label";
    hint.id = "rsi-plugin-" + page + "-hint";
    btn.setAttribute("aria-labelledby", label.id);
    btn.setAttribute("aria-describedby", hint.id);
    btn.append(hint);
    btn.addEventListener("click", event => openSettings(page, btn, event.detail === 0), {signal});
    return {page, button: btn, label, hint};
  }

  function createAuxExperimentalRow(
    key: keyof typeof auxiliaryArtwork,
    onClick: (btn: HTMLButtonElement) => void,
    tabKey?: SubPluginView,
    parent = experimentalMain,
  ) {
    const {button:btn, label} = addEntry(parent, auxiliaryArtwork[key]);
    btn.dataset.auxRow = key;
    if (tabKey) btn.dataset.pluginTab = tabKey;
    btn.addEventListener("click", () => onClick(btn), {signal});
    return {button: btn, label};
  }

  const builtinEntries = BUILTIN_PAGES.map(page => createSettingsRow(page, builtinGroup));

  const diagnosticsEntry = createSettingsRow("diagnostics", experimentalMain);
  const enhancementsAux = createAuxExperimentalRow("enhancements", btn => openSubView("enhancements", btn), "enhancements");
  const indexesAux = createAuxExperimentalRow("custom-indexes", btn => openFeature(btn,false));
  const reviewEntry = createSettingsRow("auto-review", experimentalMain);
  const workspaceAux = createAuxExperimentalRow("workspace", btn => openSubView("workspace", btn), "workspace");
  const connectorsEntry = createSettingsRow("mcp", experimentalMain);
  const profileAux = createAuxExperimentalRow("profile", btn => openSubView("profile", btn, true), "profile", experimentalExtras);
  const timelineEntry = createSettingsRow("timeline", experimentalExtras);
  const translationEntry = createSettingsRow("translation", experimentalExtras);
  const searchEntry = createSettingsRow("session-search", experimentalExtras);
  const cards = capabilityCards.map(id => {
    const {button:entry,label} = addEntry(experimentalExtras, "role-sparkle");
    entry.dataset.auxRow = id;
    entry.addEventListener("click", () => openSubView("enhancements",entry), {signal});
    return {button:entry,label,id};
  });
  const entries = [...builtinEntries, diagnosticsEntry, reviewEntry, connectorsEntry, timelineEntry, translationEntry, searchEntry];

  const featureTitle = element("h2");
  featureTitle.tabIndex = -1;
  const featureHelp = element("p","","rsi-muted-note rsi-plugin-hero-desc");
  featureHelp.id = "rsi-plugin-feature-help";
  const featureToggle = requestButton("",() => featureIsConnectors
    ? controller.preferences.setOption("connectors_enabled", !connectorsEnabled)
    : controller.preferences.setOption("custom_plugin_indexes", !customIndexesEnabled), "rsi-settings-switch");
  featureToggle.setAttribute("role","switch");
  featureToggle.setAttribute("aria-describedby",featureHelp.id);
  const featureOpen = button("",()=>{
    if (!featureIsConnectors) return selectTopTab("discover");
    openSubView("connectors",connectorsEntry.button);
    connectors?.show();
  });
  let featureIsConnectors = false;
  function showFeature() {
    const enabled = featureIsConnectors ? connectorsEnabled : customIndexesEnabled;
    featureTitle.textContent = t(featureIsConnectors ? "plugins.connectors" : "plugins.customIndexes");
    featureHelp.textContent = t(featureIsConnectors ? "plugins.connectorsHelp" : "plugins.indexesHelp");
    featureToggle.setAttribute("aria-label",featureTitle.textContent);
    featureToggle.setAttribute("aria-checked",String(enabled));
    featureOpen.hidden = !enabled;
    featureOpen.textContent = t(featureIsConnectors ? "plugins.manageServers" : "plugins.discover");
  }
  function openFeature(entry:HTMLButtonElement,isConnectors:boolean) {
    featureIsConnectors = isConnectors;
    showFeature();
    const back = button(t("pluginSettings.back"),()=>backToList(entry),"rsi-btn-ghost rsi-plugin-back");
    back.prepend(icon(doc,"chevron-right"));
    const hero = element("section","","rsi-plugin-hero");
    const heading = element("div","","rsi-plugin-heading");
    heading.append(featureTitle,featureToggle);
    hero.append(heading,featureHelp,featureOpen);
    subPanels.get("features")!.replaceChildren(back,hero);
    openSubView("features",entry,true);
  }

  async function openDiscover(addSource = false) {
    if (!customIndexesEnabled) {
      if (addSource) await controller.preferences.setOption("custom_plugin_indexes",true);
      else {
        addMenu.showPopover();
        return;
      }
    }
    if (signal.aborted || !customIndexesEnabled) return;
    selectTopTab("discover");
    if (addSource) await market?.openSourceForm();
  }

  async function openNewServer() {
    if (!connectorsEnabled) await controller.preferences.setOption("connectors_enabled",true);
    if (signal.aborted || !connectorsEnabled) return;
    openSubView("connectors",addMcpServerBtn);
    connectors?.show("");
  }

  let currentEntry: HTMLButtonElement | undefined;
  const officialList = element("div", "", "rsi-mine-entries");
  officialList.id = "rsi-official-connectors";
  const connectorEntries = Object.entries(connectorArtwork).map(([id, artwork]) => {
    const {button:btn, label} = addEntry(officialList, artwork);
    btn.dataset.auxRow = "connector-" + id;
    btn.addEventListener("click", () => {
      openSubView("connectors",btn);
      connectors?.official(id, icon(doc, artwork));
    }, {signal});
    return {id, button: btn, label};
  });
  const customList = element("div","","rsi-mine-entries");
  customList.addEventListener("click", event => {
    if (!(event.target instanceof Element)) return;
    const control = event.target.closest("button");
    const id = control?.parentElement?.dataset.server;
    if (!control || !id) return;
    if (control.getAttribute("role") === "switch") {
      void connectors?.toggle(id,control);
    } else {
      openSubView("connectors",control);
      connectors?.show(id);
    }
  }, {signal});
  connectorsGroup.append(officialList, customList);

  function disclosure(list: HTMLElement, rows: {button:HTMLButtonElement}[], initialCount: number) {
    let expanded = false;
    const more = element("button", "", "rsi-mine-more-btn");
    more.type = "button";
    more.setAttribute("aria-controls", list.id);
    list.after(more);
    function update(query: string) {
      const selected = rows.findIndex(entry => entry.button === currentEntry);
      // A selected service takes the final slot. Optional rows have no initial slots.
      const limit = selected >= initialCount ? Math.max(0, initialCount - 1) : initialCount;
      let count = 0;
      let visible = false;
      for (const [i, entry] of rows.entries()) {
        const pinned = i < limit || i === selected || entry.button.dataset.enabled === "true";
        if (!pinned) count++;
        const show = query ? matchesEntry(entry.button, query) : expanded || pinned;
        setHidden(entry.button.parentElement!, !show);
        visible ||= show;
      }
      setHidden(more, !!query || !count);
      if (!more.hidden) {
        const label = expanded ? t("plugins.mineCollapse") : t("plugins.mineExpandMore", {count});
        if (more.textContent !== label) more.textContent = label;
      }
      return visible;
    }
    function expand(next: boolean) {
      expanded = next;
      more.setAttribute("aria-expanded", String(expanded));
      update("");
    }
    more.setAttribute("aria-expanded", "false");
    more.addEventListener("click", () => expand(!expanded), {signal});
    return {
      update,
      select(previous?: HTMLButtonElement) {
        if (!expanded && !filter.value.trim() &&
            (list.contains(previous ?? null) || list.contains(currentEntry ?? null))) update("");
      },
      reveal(entry: HTMLButtonElement) {
        if (list.contains(entry) && entry.closest("[hidden]") && !filter.value.trim()) expand(true);
      },
    };
  }

  // Host inventory collapsible block (kept accessible at bottom of rail/detail when needed)
  let inventoryMessage = "";
  const status = element("details", "", "rsi-plugin-status");
  const summary = element("summary");
  const summaryLabel = element("span");
  summary.append(summaryLabel, icon(doc, "chevron-down"));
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
  }, {signal});

  const moreExperiments = disclosure(experimentalExtras, [profileAux, timelineEntry, translationEntry, searchEntry, ...cards], 0);
  const groups = [
    {group:installedGroup, list:contributed},
    {group:builtinGroup, list:builtinGroup},
    {group:connectorsGroup, list:customList, more:disclosure(officialList, connectorEntries, 6)},
    {group:experimentalGroup, list:experimentalMain, more:moreExperiments},
  ];
  groupsScroll.append(...groups.map(row => row.group), empty);

  // Resizable separator (228..320px)
  const resizer = element("div", "", "rsi-mine-resizer");
  resizer.setAttribute("role", "separator");
  resizer.setAttribute("aria-orientation", "vertical");
  resizer.tabIndex = 0;
  resizer.setAttribute("aria-valuemin", String(MINE_WIDTH_MIN));
  resizer.setAttribute("aria-valuemax", String(MINE_WIDTH_MAX));
  resizer.setAttribute("aria-valuenow", String(mineWidth));
  function setMineWidth(next: number) {
    const width = Math.max(MINE_WIDTH_MIN, Math.min(MINE_WIDTH_MAX, Math.round(next)));
    if (width === mineWidth) return;
    mineWidth = width;
    resizer.setAttribute("aria-valuenow", String(mineWidth));
    installedPanel?.style.setProperty("--mine-sidebar-width", `${mineWidth}px`);
  }
  resizer.addEventListener("keydown", event => {
    if (event.key === "Home") { event.preventDefault(); setMineWidth(MINE_WIDTH_MIN); }
    else if (event.key === "End") { event.preventDefault(); setMineWidth(MINE_WIDTH_MAX); }
    else if (event.key === "ArrowLeft") { event.preventDefault(); setMineWidth(mineWidth - 12); }
    else if (event.key === "ArrowRight") { event.preventDefault(); setMineWidth(mineWidth + 12); }
  }, {signal});
  let drag: {id:number; offset:number} | undefined;
  resizer.addEventListener("pointerdown", event => {
    if (drag || !event.isPrimary || event.button !== 0) return;
    event.preventDefault();
    resizer.setPointerCapture(event.pointerId);
    drag = {id:event.pointerId, offset:mineWidth - event.clientX};
  }, {signal});
  function resize(event: PointerEvent) {
    if (drag?.id === event.pointerId) setMineWidth(drag.offset + event.clientX);
  }
  function stopResize(event: PointerEvent) {
    if (drag?.id === event.pointerId) drag = undefined;
  }
  resizer.addEventListener("pointermove", resize, {signal});
  resizer.addEventListener("pointerup", event => {
    resize(event);
    stopResize(event);
  }, {signal});
  resizer.addEventListener("pointercancel", stopResize, {signal});
  resizer.addEventListener("lostpointercapture", stopResize, {signal});

  rail.append(searchWrap, groupsScroll, resizer);

  // Right detail pane (`UnifiedPluginDetail` or `WorkspaceEmptyState`)
  const detailPane = element("div", "", "rsi-mine-detail-pane");
  const detailInner = element("div", "", "rsi-mine-detail-inner");
  const emptyState = element("div", "", "rsi-mine-empty-state");
  const emptyTitle = element("h3");
  const emptyHint = element("p");
  emptyState.append(icon(doc, pluginsEmpty), emptyTitle, emptyHint);

  const detail = doc.createElement("div");
  detail.className = "rsi-plugin-detail";
  detail.hidden = true;

  const subPanels = new Map<SubPluginView, HTMLElement>();
  for (const key of subViews) {
    const sub = doc.createElement("div");
    sub.id = "rsi-plugins-" + key;
    if (key === "features") sub.className = "rsi-plugin-detail";
    sub.hidden = true;
    subPanels.set(key, sub);
  }

  detailInner.append(emptyState, detail, ...subPanels.values());
  detailPane.append(detailInner, status);

  let installedPanel: HTMLElement | undefined;
  const sectionRefresh: Partial<Record<SubPluginView, () => void>> = {
    enhancements: () => enhancements?.refresh(),
    workspace: () => void controller.refreshWorkspacePlugins(),
    connectors: () => void connectors?.reload(),
  };

  function syncHeaderRefresh() {
    const local = activeSubView && sectionRefresh[activeSubView];
    const busy = activeSubView === "enhancements" ? enhancements?.busy :
      !local && inventoryMessage === "plugin.state.loading";
    topRefresh.title = topRefresh.ariaLabel = t(local ? "tasks.refresh" : "plugins.refreshHostStatus");
    topRefresh.ariaBusy = topRefresh.ariaDisabled = busy ? "true" : null;
  }

  function syncRailSelection(activeBtn?: HTMLButtonElement) {
    syncHeaderRefresh();
    if (currentEntry !== activeBtn) {
      const previous = currentEntry;
      previous?.removeAttribute("aria-current");
      previous?.closest(".rsi-mine-entry-row")?.classList.remove("is-selected");
      currentEntry = activeBtn;
      if (currentEntry !== addMcpServerBtn) currentEntry?.setAttribute("aria-current", "page");
      currentEntry?.closest(".rsi-mine-entry-row")?.classList.add("is-selected");
      for (const {more} of groups) more?.select(previous);
    }
    if (installedPanel) {
      if (activeBtn || activeSubView) installedPanel.dataset.mobileDetail = "true";
      else delete installedPanel.dataset.mobileDetail;
    }
  }

  function hideAllSubPanels() {
    if (activeSubView === "connectors") connectors?.dismiss?.();
    activeSubView = undefined;
    for (const sub of subPanels.values()) sub.hidden = true;
  }

  function closeDetail() {
    const previous = settings;
    settings = undefined;
    previous?.dispose();
    delete detail.dataset.pluginSettings;
  }

  function showOverview() {
    closeDetail();
    hideAllSubPanels();
    detail.replaceChildren();
    detail.hidden = true;
    emptyState.hidden = false;
    syncRailSelection(undefined);
  }

  function backToList(entry: HTMLButtonElement) {
    showOverview();
    for (const {more} of groups) more?.reveal(entry);
    if (!entry.isConnected) summary.focus();
    else (entry.closest("[hidden]") ? filter : entry).focus();
  }

  function serverRows(servers:Server[],active?:string) {
    const focused = customList.contains(doc.activeElement) ? (doc.activeElement as HTMLElement).closest<HTMLElement>("[data-server]")?.dataset.server : undefined;
    const focusedSwitch = doc.activeElement?.getAttribute("role") === "switch";
    customList.replaceChildren();
    for (const server of servers) {
      const {row, button:btn} = addEntry(customList, pluginArtwork.default, server.id);
      row.dataset.server = server.id;
      btn.dataset.auxRow = server.id;
      const sw = element("button", "", "rsi-settings-switch");
      sw.type = "button";
      sw.setAttribute("role", "switch");
      sw.setAttribute("aria-checked",String(server.enabled));
      sw.setAttribute("aria-label",server.id);
      btn.after(sw);
      if (active === server.id && activeSubView === "connectors") syncRailSelection(btn);
      if (focused === server.id) (focusedSwitch ? sw : btn).focus();
    }
    filterSettings();
  }

  function ensureConnectors() {
    if (connectors) return;
    const host = element("div","","rsi-plugin-detail");
    host.dataset.pluginSettings = "mcp";
    subPanels.get("connectors")!.append(host);
    connectors = mountMcpSettings(host,controller.mux,slots,{
      host:screen,
      update:serverRows,
      showingServers: () => activeSubView === "connectors" && !officialList.contains(currentEntry ?? null),
      select(id) {
        if (activeSubView !== "connectors") return;
        const row = id ? customList.querySelector<HTMLButtonElement>(`[data-server="${CSS.escape(id)}"] .rsi-mine-entry-btn`) : undefined;
        syncRailSelection(row ?? (id === "" ? addMcpServerBtn : connectorsEntry.button));
      },
      error(text) {notice.textContent = text; notice.hidden = false;},
      back() {backToList(currentEntry ?? connectorsEntry.button);},
    });
  }

  function openSubView(view: SubPluginView, trigger: HTMLButtonElement, focusHeading = false) {
    if (selected !== "installed") selectTopTab("installed");
    if (activeSubView === "connectors" && view !== "connectors") connectors?.dismiss();
    closeDetail();
    detail.replaceChildren();
    detail.hidden = true;
    emptyState.hidden = true;
    for (const [k, sub] of subPanels) sub.hidden = k !== view;
    activeSubView = view;
    const panel = subPanels.get(view)!;
    if (!panel.hasChildNodes()) {
      if (view === "connectors") {
        ensureConnectors();
      } else if (view === "workspace") {
        showWorkspace(panel);
        void controller.refreshWorkspacePlugins();
      } else if (view === "profile") {
        panel.className = "rsi-plugin-detail";
        stopProfile = mountPluginProfile(panel, controller.mux, () => backToList(profileAux.button));
      } else if (view === "enhancements") {
        const back = button(t("pluginSettings.back"), () => backToList(currentEntry ?? enhancementsAux.button),
          "rsi-btn-ghost rsi-plugin-back");
        back.prepend(icon(doc,"chevron-right"));
        enhancements = mountPluginEnhancements(panel, controller.mux, {
          syncHeaderRefresh,
          openProfile: () => {
            clearUnmatchedFilter(profileAux.button);
            openSubView("profile", profileAux.button, true);
          },
          openDiscover: () => void openDiscover(),
        });
        panel.prepend(back);
      }
    } else {
      if (view === "workspace" && !workspaceActions) updateWorkspace();
      if (view === "enhancements" && trigger === enhancementsAux.button) enhancements?.refresh();
    }
    syncRailSelection(trigger);
    if (focusHeading || (doc.defaultView?.innerWidth ?? 1024) < 768) {
      focusPluginDetail(panel);
    }
    if (view === "enhancements") enhancements?.reveal(trigger === enhancementsAux.button ? undefined : trigger.dataset.auxRow);
  }

  function entryFor(section: string, entry: string) {
    for (const row of contributed.querySelectorAll<HTMLButtonElement>("button[data-plugin-entry]")) {
      if (row.dataset.pluginSection === section && row.dataset.pluginEntry === entry) return row;
    }
  }

  function openSettings(
    page: PluginPage | RegisteredSlotContribution | HostInstance,
    entry: HTMLButtonElement,
    keyboard = false,
  ) {
    if (page === "mcp") {
      openFeature(entry,true);
      return;
    }
    if (selected !== "installed") selectTopTab("installed");
    if (settings?.entry === entry) {
      focusPluginDetail(detail);
      return;
    }
    hideAllSubPanels();
    closeDetail();
    emptyState.hidden = true;
    detail.hidden = false;
    detailPane.scrollTop = 0;
    syncRailSelection(entry);
    const back = () => backToList(entry);
    if (typeof page === "string") {
      settings = {entry, ...mountPluginSettings(detail, page, controller, slots, searchSettings, back, handles)};
      return;
    }

    const backBtn = button(t("pluginSettings.back"), back, "rsi-btn-ghost rsi-plugin-back");
    if ("instance" in page) {
      const row = {rowId:page.instance, moduleName:moduleOf(page)!, enabled:page.enabled};
      const dispose = mountPluginConfig(detail, slots, handles, {kind:"row", row}, backBtn,
        t("plugin.state." + instanceState(page)));
      settings = {entry, dispose};
      return;
    }

    const {pluginId, id} = page;
    const parts = mountPluginDetail(detail, handles, {kind:"item", pluginId, id}, backBtn);
    const props = (active: () => boolean) => ({
      view: "page", entryId: id,
      clearSelection() { if (active()) back(); },
      selectEntry(next: string) {
        if (!active()) return;
        entryFor(pluginId, next)?.click();
      },
    });
    const ownPage = (host: HTMLElement) =>
      slots.mountContribution(page, host, "page:" + pluginId + ":" + id, props, "root");
    const section = handles["plugins.section.detail"]?.mountOutlet(parts.body, {
      entryKey: pluginId, props, mountFallback: ownPage,
      onSelection(_, hadFocus) { if (hadFocus) focusPluginDetail(detail); },
    });
    const release = section?.dispose ?? ownPage(parts.body);
    settings = {entry, dispose() {
      release();
      parts.dispose();
    }};
    focusPluginDetail(detail);
  }

  const showItems = slotList<true>(contributed, slots, "plugins.item", (item, host) => {
    const itemTitle = item.title || item.id;
    const {button:row} = addEntry(host, pluginArtwork.default, itemTitle);
    row.setAttribute("aria-label", itemTitle);
    row.dataset.pluginSection = item.pluginId;
    row.dataset.pluginEntry = item.id;
    row.onclick = () => openSettings(item, row);
    const hint = element("small", "", "rsi-sr-only");
    row.append(hint);
    const release = slots.mountContribution(item, hint, "summary:" + item.pluginId + ":" + item.id,
      {view: "summary"}, "root");
    return () => {
      const isSelected = settings?.entry === row;
      const focused = row === doc.activeElement || (isSelected && detail.contains(doc.activeElement));
      row.onclick = null;
      if (isSelected) showOverview();
      release();
      if (focused && !signal.aborted) filter.focus();
    };
  }, {arrangeWithSiblings:filterSettings});
  showItems(true);

  function setHidden(node: HTMLElement, hidden: boolean) {
    if (node.hidden !== hidden) node.hidden = hidden;
  }

  function matchesEntry(entry: HTMLButtonElement, query: string) {
    const {settingsPage, pluginEntry, auxRow, pluginSection} = entry.dataset;
    return `${pluginSection ?? ""} ${settingsPage ?? pluginEntry ?? auxRow} ${entry.textContent}`.toLowerCase().includes(query);
  }

  function clearUnmatchedFilter(entry: HTMLButtonElement) {
    if (filter.value && entry.closest("[hidden]")) clearFilter();
  }

  function clearFilter() {
    filter.value = "";
    filterSettings();
  }

  function filterSettings() {
    const query = filter.value.trim().toLowerCase();
    setHidden(clearSearch, !filter.value);
    let found = false;
    for (const {group, list, more} of groups) {
      if (group === connectorsGroup && !connectorsEnabled) {
        setHidden(group, true);
        continue;
      }
      let visible = more?.update(query) ?? false;
      for (const entry of list.querySelectorAll<HTMLButtonElement>(".rsi-mine-entry-btn")) {
        const match = !query || matchesEntry(entry, query);
        setHidden(entry.parentElement!, !match);
        visible ||= match;
      }
      setHidden(group, !visible);
      found ||= visible;
    }
    setHidden(empty, !query || found);
  }

  filter.addEventListener("input", filterSettings, {signal});
  filter.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      for (const row of rail.querySelectorAll<HTMLButtonElement>(".rsi-mine-entry-btn")) {
        if (!row.closest("[hidden]")) {
          row.click();
          break;
        }
      }
    } else if (event.key === "Escape" && filter.value) {
      event.preventDefault();
      event.stopPropagation();
      clearFilter();
    }
  }, {signal});

  topRefresh.addEventListener("click", () => {
    const reload = activeSubView && sectionRefresh[activeSubView];
    if (reload) return reload();
    if (inventoryMessage === "plugin.state.loading") return;
    // Opening an unloaded disclosure schedules its own read in the toggle handler.
    if (status.open || installedPage) void loadInventory(installedPage?.offset ?? 0);
    status.open = true;
    status.scrollIntoView({block:"nearest"});
  }, {signal});

  let workspaceActions: AbortController | undefined;
  let installedPage: HostPluginPage | null = null;
  const panels = new Map<TopPluginTab, {panel: HTMLElement; control: HTMLButtonElement}>();
  let selected: TopPluginTab | undefined;

  let stopConfigs: (() => void) | undefined;
  function syncRowLinks() {
    if (!installedPage) return;
    const items = slots.contributionsFor("plugins.row.config");
    if (!items.length && !inventory.querySelector("[data-configure-row]")) return;
    installedPage.plugins.forEach((row, i) => {
      const plugin = moduleOf(row);
      if (!plugin) return;
      const key = plugin + "#" + row.instance;
      const line = inventory.children[i]!;
      const previous = line.querySelector("[data-configure-row]");
      if (!items.some(item => item.key === key)) {
        if (previous === doc.activeElement) summary.focus();
        previous?.remove();
      } else if (!previous) {
        const action = button(t("plugins.configure"), () => {
          if (inventoryMessage !== "plugin.state.loading") openSettings(row, action);
        });
        action.dataset.configureRow = key;
        action.setAttribute("aria-label", t("plugins.configureInstance", {name:row.instance}));
        line.append(action);
      }
    });
  }

  function showInventory(page: HostPluginPage) {
    summaryLabel.textContent = t("settings.plugins.hostInventory") + " (" + page.total + ")";
    inventory.replaceChildren();
    inventory.dataset.section = "host-plugins";
    inventory.dataset.offset = String(page.offset);
    if (!page.plugins.length) inventory.append(element("p", t(page.total ? "plugins.emptyPage" : "plugins.empty")));
    for (const row of page.plugins) {
      const line = element("div", "", "rsi-card-header");
      const plugin = moduleOf(row);
      const name = plugin && plugin !== row.instance ? row.instance + " (" + plugin + ")" : row.instance;
      const state = instanceState(row);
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
    if (handles["plugins.row.config"]) {
      stopConfigs ??= slots.subscribe("plugins.row.config", syncRowLinks);
      syncRowLinks();
    }
  }

  function showMessage(key: string) {
    inventoryMessage = key;
    syncHeaderRefresh();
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
      page = await readHostPlugins(controller.mux, offset, signal);
    } catch {
      if (signal.aborted) return;
      showMessage(installedPage ? "plugins.stale" : "plugins.readFailed");
      return;
    }
    if (signal.aborted) return;
    const moveFocus = pages.contains(doc.activeElement);
    installedPage = page;
    showInventory(page);
    showMessage("");
    if (moveFocus) {
      inventory.focus();
      inventory.scrollIntoView({block: "start"});
    }
  }

  let releaseTab: (() => void) | undefined;

  function mountTabPage(item: RegisteredSlotContribution, panel: HTMLElement) {
    let page: string | undefined;
    let stop: (() => void) | undefined;
    function navigate(next?: string) {
      if (page === next) return;
      page = next;
      render();
      panel.focus();
    }
    const render = createSlotRefresh(() => {
      stop?.();
      panel.replaceChildren();
      panel.scrollTop = 0;
      if (page !== undefined) {
        const label = t("plugins.backToTab", {name:item.title || item.id});
        panel.append(button(label, () => navigate(), "rsi-btn-ghost"));
      }
      const body = element("div");
      panel.append(body);
      stop = slots.mountContribution(item, body, panel.id, active => ({
        page,
        openPage(next: string) { if (active()) navigate(next); },
        closePage() { if (active()) navigate(); },
      }), "root");
    });
    render();
    return () => {
      stop?.();
      panel.replaceChildren();
    };
  }

  function selectTopTab(tab: TopPluginTab, resetSubView = false) {
    if (tab === "discover" && !customIndexesEnabled) return;
    const {panel, control} = panels.get(tab)!;
    notice.hidden = true;
    if (control.tabIndex !== 0) {
      const previous = bar.querySelector<HTMLElement>('[tabindex="0"]');
      if (previous) previous.tabIndex = -1;
      control.tabIndex = 0;
    }
    if (tab === selected) {
      if (tab === "installed" && resetSubView && (activeSubView || (settings && (doc.defaultView?.innerWidth ?? 1024) < 768))) {
        showOverview();
      }
      return;
    }
    if (selected !== undefined) {
      const previous = panels.get(selected)!;
      previous.control.setAttribute("aria-selected", "false");
      previous.panel.hidden = true;
      if (selected === "installed") {
        settings?.dismiss?.();
        if (activeSubView === "connectors") connectors?.dismiss?.();
      }
      if (selected === "discover") market?.syncActions();
      releaseTab?.();
      releaseTab = undefined;
    }
    selected = tab;
    topRefresh.hidden = addGroup.hidden = tab !== "installed";
    syncTopTabTitles();
    control.setAttribute("aria-selected", "true");
    panel.hidden = false;
    if (tab === "installed" && resetSubView && activeSubView) {
      hideAllSubPanels();
      if (!settings) emptyState.hidden = false;
      else detail.hidden = false;
      syncRailSelection(settings?.entry);
    }
    if (panel.hasChildNodes()) {
      if (tab === "discover") market?.syncActions();
      return;
    }
    if (typeof tab !== "string") releaseTab = mountTabPage(tab, panel);
    if (tab === "installed") {
      installedPanel = panel;
      panel.style.setProperty("--mine-sidebar-width", `${mineWidth}px`);
      panel.append(rail, detailPane);
    }
    if (tab === "discover") market = mountPackageMarket(panel, controller.mux, slots, handles);
  }

  function addTab(tab: TopPluginTab, parent: HTMLElement, key: string) {
    const control = doc.createElement("button");
    control.type = "button";
    control.dataset.pluginTab = key;
    control.setAttribute("role", "tab");
    control.setAttribute("aria-selected", "false");
    control.tabIndex = -1;
    if (typeof tab === "string") {
      control.append(icon(doc, tab === "installed" ? "plugins" : "search"), doc.createElement("span"));
      control.addEventListener("click", () => selectTopTab(tab, tab === "installed"), {signal});
    } else control.onclick = () => selectTopTab(tab);
    parent.append(control);
    const panel = doc.createElement("section");
    panel.hidden = true;
    panel.tabIndex = 0;
    panel.id = "rsi-plugins-" + key;
    panel.setAttribute("role", "tabpanel");
    control.id = panel.id + "-tab";
    control.setAttribute("aria-controls", panel.id);
    panel.setAttribute("aria-labelledby", control.id);
    const view = {control, panel};
    panels.set(tab, view);
    content.append(panel);
    return view;
  }

  for (const tab of topTabs) addTab(tab, bar, tab);
  const more = element("span");
  bar.append(more);
  let tabId = 0;
  const showTabs = slotList<true>(more, slots, "plugins.tab", (item, host) => {
    const {control, panel} = addTab(item, host, "extra-" + ++tabId);
    control.textContent = item.title || item.id;
    return () => {
      control.onclick = null;
      const focused = control === doc.activeElement || panel.contains(doc.activeElement);
      if (!panel.hidden && !signal.aborted) selectTopTab("installed");
      panels.delete(item);
      panel.remove();
      if ((focused || control.tabIndex === 0) && !signal.aborted) {
        const current = panels.get(selected!)!.control;
        current.tabIndex = 0;
        if (focused) current.focus();
      }
    };
  });
  showTabs(true);

  function showWorkspace(panel: HTMLElement) {
    workspaceActions = new AbortController();
    renderWorkspace(panel, controller, workspaceActions.signal);
  }

  function updateWorkspace() {
    const panel = subPanels.get("workspace");
    if (!panel?.hasChildNodes()) return;
    workspaceActions?.abort();
    workspaceActions = undefined;
    if (panel.hidden) return;
    const focus = panel.contains(doc.activeElement) ? doc.activeElement as HTMLElement : null;
    const action = focus?.dataset.action;
    const rowId = focus?.closest<HTMLElement>("[data-workspace-plugin-id]")?.dataset.workspacePluginId;
    showWorkspace(panel);
    if (focus) {
      const target = (action && panel.querySelector<HTMLElement>('[data-action="' + CSS.escape(action) + '"]')) ||
        (rowId && panel.querySelector<HTMLElement>('[data-workspace-plugin-id="' + CSS.escape(rowId) + '"] button')) ||
        panel;
      target.focus({preventScroll:true});
    }
  }

  function syncTopTabTitles() {
    const installedCtrl = panels.get("installed")!.control;
    installedCtrl.title = customIndexesEnabled ? t("plugins.myPlugins") : t("nav.plugins");
    installedCtrl.setAttribute("aria-label", installedCtrl.title);
    installedCtrl.lastElementChild!.textContent = installedCtrl.title;
    const discoverCtrl = panels.get("discover")!.control;
    discoverCtrl.title = t("plugins.discover");
    discoverCtrl.setAttribute("aria-label", discoverCtrl.title);
    discoverCtrl.lastElementChild!.textContent = discoverCtrl.title;
  }

  function entryHint({button,hint,page}: typeof entries[number]) {
    const enabled = page === "auto-review" ? controller.setup.autoReview.getSnapshot()?.value.enabled
      : page === "session-search" ? searchSettings.getSnapshot()?.value.agent_search_enabled
      : page === "mcp" ? connectorsEnabled : undefined;
    if (enabled === undefined) delete button.dataset.enabled;
    else button.dataset.enabled = String(enabled);
    const summary = t("pluginSettings." + page + ".summary");
    button.title = hint.textContent = enabled === undefined ? summary :
      t(enabled ? "pluginSettings.on" : "pluginSettings.off", {summary});
  }

  function syncSearch() {
    entryHint(searchEntry);
    moreExperiments.update(filter.value.trim().toLowerCase());
  }
  function labels() {
    title.textContent = t("nav.plugins");
    topRefreshLabel.textContent = t("tasks.refresh");
    syncHeaderRefresh();
    addBtnLabel.textContent = t("plugins.addPlugin");
    addBtn.setAttribute("aria-label", t("plugins.addPlugin"));
    addCaret.setAttribute("aria-label", t("plugins.addMethod"));
    addMenu.setAttribute("aria-label", t("plugins.addMethod"));
    installThirdPartyTitle.textContent = t("plugins.installThirdParty");
    installThirdPartyDesc.textContent = t("plugins.installThirdPartyDesc");
    back.setAttribute("aria-label", t("plugins.back"));
    back.title = t("plugins.back");
    rail.setAttribute("aria-label", t("plugins.mineNavigation"));
    resizer.setAttribute("aria-label", t("pluginSettings.resize"));
    heading.textContent = t("plugins.builtinGroup");
    extensions.textContent = t("plugins.installed");
    connectorsGroupTitle.textContent = t("plugins.connectors");
    addMcpServerBtn.title = t("mcp.addServer");
    addMcpServerBtn.setAttribute("aria-label", t("mcp.addServer"));
    experimentalTitle.textContent = t("plugins.experimentalGroup");
    filter.placeholder = t("plugins.mineSearchNames");
    filter.setAttribute("aria-label", filter.placeholder);
    clearSearch.title = t("nav.searchClear");
    clearSearch.setAttribute("aria-label", clearSearch.title);
    empty.textContent = t("plugins.mineSearchEmpty");
    emptyTitle.textContent = t("plugins.mineSelectTitle");
    emptyHint.textContent = t("plugins.mineSelectHint");
    summaryLabel.textContent = t("settings.plugins.hostInventory");
    refresh.textContent = t("tasks.refresh");
    for (const entry of entries) {
      const {page, label} = entry;
      label.textContent = page === "mcp" ? t("plugins.connectors") : t("pluginSettings." + page);
      entryHint(entry);
    }
    for (const {id,label,button} of cards) {
      label.textContent = t("enhancements.item." + id + ".title");
      button.title = t("enhancements.item." + id + ".summary");
    }
    for (const item of connectorEntries) {
      item.label.textContent = t("plugins.connector." + item.id);
      item.button.setAttribute("aria-label", item.label.textContent);
    }
    addConnector.textContent = t("mcp.addServer");
    if (activeSubView === "features") showFeature();
    indexesAux.label.textContent = t("plugins.customIndexes");
    workspaceAux.label.textContent = t("plugins.workspace");
    profileAux.label.textContent = t("plugins.profile");
    enhancementsAux.label.textContent = t("plugins.enhancements");
    filterSettings();
    syncTopTabTitles();
  }
  function syncFeatures() {
    const profile = controller.preferences.store.getSnapshot();
    const connect = profile.connectors_enabled === true;
    const discover = profile.custom_plugin_indexes === true;
    const featureChanged = featureIsConnectors ? connect !== connectorsEnabled : discover !== customIndexesEnabled;
    if (discover !== customIndexesEnabled || selected === undefined) {
      customIndexesEnabled = discover;
      const {control,panel} = panels.get("discover")!;
      if (discover) bar.insertBefore(control,more);
      else {
        if (selected === "discover") selectTopTab("installed");
        control.remove();
        market?.dispose();
        market = undefined;
        panel.replaceChildren();
      }
      syncTopTabTitles();
    }
    if (connect !== connectorsEnabled || selected === undefined) {
      connectorsEnabled = connect;
      entryHint(connectorsEntry);
      if (connect) ensureConnectors();
      else {
        if (activeSubView === "connectors") showOverview();
        connectors?.dispose();
        connectors = undefined;
        subPanels.get("connectors")!.replaceChildren();
        customList.replaceChildren();
      }
      filterSettings();
    }
    if (activeSubView === "features" && featureChanged) showFeature();
  }
  type History = Configuration<{agent_search_enabled:boolean}>;
  const searchSettings = createStore<History | null>(null);
  const stopSearch = controller.mux.subscribe<History>(`/api/v2/${SETTINGS_API}/settings/observe/1/stream`, {namespace:"rsi.history"}, {
    onItem:searchSettings.setState,
    onError:() => searchSettings.setState(null),
    onEnd:() => searchSettings.setState(null),
  });
  searchSettings.subscribe(syncSearch);
  controller.setup.watchAutoReview();
  const stopReview = controller.setup.autoReview.subscribe(() => entryHint(reviewEntry));
  syncFeatures();
  const stopFeatures = controller.preferences.store.subscribe(syncFeatures);
  labels();
  selectTopTab("installed");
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
    navigate(target: PluginDestination, request?: AbortSignal) {
      if (target.kind === "bundle") {
        selectTopTab("discover");
        market?.openBundle(target.packageName, request);
        return;
      }
      selectTopTab("installed");
      const item = target.kind === "item" ? entries.find(row => row.page === target.id) : undefined;
      const entry = target.kind === "section" ? entryFor(target.sectionId, target.entryId) : item?.button;
      if (!entry) return showOverview();
      clearUnmatchedFilter(entry);
      if (item) return openSettings(item.page, entry, true);
      if (entry.closest("[hidden]")) return showOverview();
      entry.click();
    },
    dispose() {
      lifetime.abort();
      workspaceActions?.abort();
      stopFeatures();
      stopSearch();
      stopReview();
      stopModel();
      stopConfigs?.();
      stopSetup();
      stopProfile?.();
      enhancements?.dispose();
      market?.dispose();
      connectors?.dispose();
      closeDetail();
      showItems(undefined);
      releaseTab?.();
      showTabs(undefined);
      stopLocale();
      container.replaceChildren();
    },
  };
}
