import { tabList } from "../primitives/tab-list.ts";
import { createPanelDrag, createWidthDivider } from "../primitives/inspector-divider.ts";
import { mountPluginProfile } from "./plugin-profile.ts";
import { mountPackageMarket } from "./plugin-market.ts";
import { pluginControls } from "./plugin-configuration.ts";
import { mountPluginSettings, pluginPages, type PluginPage } from "./plugin-settings.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { slotList } from "./slot-list.ts";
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
type PluginSubject =
  | {kind: "item"; pluginId: string; id: string}
  | {kind: "row"; row: {rowId: string; moduleName: string; enabled: boolean}};

function instanceState(row: HostInstance) {
  return row.observed?.state ?? (row.enabled ? "unobserved" : "disabled");
}

function moduleOf(row: HostInstance) {
  return row.desired_plugin ?? row.observed?.plugin;
}

function mountPluginDetail(
  panel: HTMLElement,
  handles: InstalledWorkbenchComposition["handles"],
  subject: PluginSubject,
  back: HTMLButtonElement,
) {
  const doc = panel.ownerDocument;
  const head = doc.createElement("div");
  head.className = "rsi-inline-row";
  const body = doc.createElement("div");
  const actions = doc.createElement("div");
  const badges = doc.createElement("div");
  const sections = doc.createElement("div");
  head.append(back, actions, badges);
  panel.replaceChildren(head, body, sections);
  const options = {props:{subject}, focusOnRemoval:() => back.focus()};
  const controls = handles["plugins.detail.actions"]?.mountOutlet(actions, options);
  const tags = handles["plugins.detail.badge"]?.mountOutlet(badges, options);
  const tail = handles["plugins.detail.section"]?.mountOutlet(sections, options);
  return {
    body,
    dispose() {
      controls?.dispose();
      tags?.dispose();
      tail?.dispose();
    },
  };
}

const tabs = ["installed", "discover", "workspace", "connectors", "profile"] as const;
type PluginTab = typeof tabs[number] | RegisteredSlotContribution;
const settingsIcons: Record<PluginPage, WorkbenchIcon> = {
  subagent: "fork", search: "search", loop: "restore", shell: "terminal", mcp: "plugins", diagnostics: "sliders",
};

export function mountPluginWorkspace(container: HTMLElement, controller: WorkbenchController,
    navigation: HTMLElement | null, close: () => void, slots: SlotRegistry,
    handles: InstalledWorkbenchComposition["handles"]) {
  const doc = container.ownerDocument;
  const lifetime = new AbortController();
  const {signal} = lifetime;
  const header = doc.createElement("header");
  const back = doc.createElement("button");
  back.type = "button";
  back.className = "rsi-btn-ghost";
  back.dataset.action = "close-plugins";
  back.append(icon(doc, "back"));
  back.addEventListener("click", close, {signal});
  const title = doc.createElement("h1");
  title.tabIndex = -1;
  title.id = "rsi-plugins-title";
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
  header.append(title, bar, back);
  container.replaceChildren(header, notice, content);

  let stopProfile: (() => void) | undefined;
  let market: ReturnType<typeof mountPackageMarket> | undefined;
  let connectors: ReturnType<typeof mountPluginSettings> | undefined;
  let settings: {entry: HTMLButtonElement; dispose(): void; dismiss?(): void} | undefined;
  const {element, button} = pluginControls(doc);
  const directory = element("div", "", "rsi-plugin-directory");
  directory.id = "rsi-plugin-directory";
  const drag = createPanelDrag(doc);
  const listSize = createWidthDivider(directory, drag.bind, {
    className: "rsi-plugin-divider", edge: "right", minimum: 228,
    resize: width => content.style.setProperty("--rsi-plugin-list-width", width + "px"),
  });
  listSize.sync(320);
  const field = element("label", "", "rsi-list-search");
  const filter = element("input");
  filter.type = "search";
  field.append(icon(doc, "search"), filter);
  const heading = element("h2");
  const shortcuts = element("div", "", "rsi-plugin-shortcuts");
  const empty = element("p", "", "rsi-muted-note");
  empty.setAttribute("role", "status");
  const extensions = element("h2");
  const contributed = element("div", "", "rsi-plugin-shortcuts");
  directory.append(field, heading, shortcuts, extensions, contributed, empty);
  const overview = element("div", "", "rsi-plugin-overview");
  const intro = element("p", "", "rsi-muted-note");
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
  }, {signal});
  const detail = doc.createElement("div");
  detail.className = "rsi-plugin-detail";
  detail.hidden = true;
  overview.append(icon(doc, "plugins"), status, intro);

  function closeDetail() {
    const previous = settings;
    previous?.entry.removeAttribute("aria-current");
    settings = undefined;
    previous?.dispose();
    delete detail.dataset.pluginSettings;
  }

  function showOverview() {
    closeDetail();
    detail.replaceChildren();
    detail.hidden = true;
    overview.hidden = false;
  }

  function focusDetail() {
    const target = detail.querySelector("h2") ?? detail;
    target.tabIndex = -1;
    target.focus();
  }

  function openSettings(page: PluginPage | RegisteredSlotContribution | HostInstance, entry: HTMLButtonElement) {
    if (page === "mcp") {
      select("connectors");
      panels.get("connectors")!.panel.querySelector("h2")!.focus();
      return;
    }
    if (settings?.entry === entry) {
      focusDetail();
      return;
    }
    closeDetail();
    entry.setAttribute("aria-current", "page");
    overview.hidden = true;
    detail.hidden = false;
    detail.scrollTop = 0;
    function backToList() {
      showOverview();
      if (!entry.isConnected) summary.focus();
      else (entry.hidden ? filter : entry).focus();
    }
    if (typeof page === "string") {
      settings = {entry, ...mountPluginSettings(detail, page, controller.mux, backToList, handles["plugins.item.control"])};
      return;
    }

    const back = button(t("pluginSettings.back"), backToList, "rsi-btn-ghost");
    if ("instance" in page) {
      const row = {rowId:page.instance, moduleName:moduleOf(page)!, enabled:page.enabled};
      const parts = mountPluginDetail(detail, handles, {kind:"row", row}, back);
      const heading = element("div");
      const form = element("div");
      parts.body.append(heading, form);
      const release = slots.mountFactory("plugins.detail.shell", heading, {
        title:row.rowId, description:row.moduleName, statusTag:t("plugin.state." + instanceState(page)),
      }, {focusOnRemoval:() => back.focus()});
      const config = handles["plugins.row.config"]!.mountOutlet(form, {
        entryKey:entry.dataset.configureRow, props:{view:"page"},
        onSelection(view, hadFocus) {
          if (!view && settings?.entry === entry) backToList();
          else if (hadFocus) focusDetail();
        },
      });
      settings = {entry, dispose() {
        config.dispose();
        release();
        parts.dispose();
      }};
      focusDetail();
      return;
    }

    const {pluginId, id} = page;
    const parts = mountPluginDetail(detail, handles, {kind:"item", pluginId, id}, back);
    const props = (active: () => boolean) => ({
      view: "page", entryId: id,
      clearSelection() { if (active()) backToList(); },
      selectEntry(next: string) {
        if (!active()) return;
        for (const target of contributed.querySelectorAll<HTMLButtonElement>("button[data-plugin-entry]")) {
          if (target.dataset.pluginSection === pluginId && target.dataset.pluginEntry === next) {
            target.click();
            return;
          }
        }
      },
    });
    const ownPage = (host: HTMLElement) =>
      slots.mountContribution(page, host, "page:" + pluginId + ":" + id, props, "root");
    const section = handles["plugins.section.detail"]?.mountOutlet(parts.body, {
      entryKey: pluginId, props, mountFallback: ownPage,
      onSelection(_, hadFocus) { if (hadFocus) focusDetail(); },
    });
    const release = section?.dispose ?? ownPage(parts.body);
    settings = {entry, dispose() {
      release();
      parts.dispose();
    }};
    focusDetail();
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
    button.append(icon(doc, settingsIcons[page]), label, " ", hint);
    button.addEventListener("click", () => openSettings(page, button), {signal});
    shortcuts.append(button);
    return {page, button, label, hint};
  });

  function applyFilter(query: string, row: HTMLButtonElement) {
    row.hidden = !!query && !((row.dataset.settingsPage ?? row.dataset.pluginEntry) + " " + row.textContent)
      .toLowerCase().includes(query);
  }
  const showItems = slotList<true>(contributed, slots, "plugins.item", (item, host) => {
    const row = element("button");
    row.type = "button";
    const title = item.title || item.id;
    row.setAttribute("aria-label", title);
    row.dataset.pluginSection = item.pluginId;
    row.dataset.pluginEntry = item.id;
    row.onclick = () => openSettings(item, row);
    const hint = element("small");
    row.append(icon(doc, "plugins"), element("span", title), " ", hint);
    host.append(row);
    const release = slots.mountContribution(item, hint, "summary:" + item.pluginId + ":" + item.id,
      {view: "summary"}, "root");
    applyFilter(filter.value.trim().toLowerCase(), row);
    return () => {
      const selected = settings?.entry === row;
      const focused = row === doc.activeElement || (selected && detail.contains(doc.activeElement));
      row.onclick = null;
      if (selected) showOverview();
      release();
      if (focused && !signal.aborted) filter.focus();
    };
  });
  showItems(true);

  function filterSettings() {
    const query = filter.value.trim().toLowerCase();
    for (const row of directory.querySelectorAll<HTMLButtonElement>("[data-settings-page], [data-plugin-entry]")) {
      applyFilter(query, row);
    }
  }

  filter.addEventListener("input", filterSettings, {signal});
  filter.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      directory.querySelector<HTMLButtonElement>(".rsi-plugin-shortcuts button:not([hidden])")?.click();
    } else if (event.key === "Escape" && filter.value) {
      event.preventDefault();
      event.stopPropagation();
      filter.value = "";
      filterSettings();
    }
  }, {signal});
  let workspaceActions: AbortController | undefined;
  let installedPage: HostPluginPage | null = null;
  const panels = new Map<PluginTab, {panel: HTMLElement; control: HTMLButtonElement}>();
  let selected: PluginTab | undefined;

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
    summary.textContent = t("settings.plugins.hostInventory") + " (" + page.total + ")";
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
      page = await controller.setup.readHostPlugins(offset, signal);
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

  function select(tab: PluginTab) {
    const {panel, control} = panels.get(tab)!;
    notice.hidden = true;
    if (control.tabIndex !== 0) {
      const previous = bar.querySelector<HTMLElement>('[tabindex="0"]');
      if (previous) previous.tabIndex = -1;
      control.tabIndex = 0;
    }
    if (tab === selected) return;
    if (selected !== undefined) {
      const previous = panels.get(selected)!;
      previous.control.setAttribute("aria-selected", "false");
      previous.panel.hidden = true;
      if (selected === "installed") {
        drag.cancel();
        settings?.dismiss?.();
      }
      if (selected === "connectors") connectors?.dismiss?.();
      if (selected === "discover") market?.syncActions();
      releaseTab?.();
      releaseTab = undefined;
    }
    selected = tab;
    control.setAttribute("aria-selected", "true");
    panel.hidden = false;
    if (panel.hasChildNodes()) {
      if (tab === "workspace" && !workspaceActions) updateWorkspace();
      if (tab === "discover") market?.syncActions();
      return;
    }
    if (typeof tab !== "string") releaseTab = mountTabPage(tab, panel);
    if (tab === "installed") panel.append(directory, listSize.divider, overview, detail);
    if (tab === "discover") market = mountPackageMarket(panel, controller.mux, handles);
    if (tab === "connectors") {
      const servers = doc.createElement("div");
      servers.className = "rsi-plugin-detail";
      panel.append(servers);
      connectors = mountPluginSettings(servers, "mcp", controller.mux);
    }
    if (tab === "workspace") {
      showWorkspace(panel);
      void controller.refreshWorkspacePlugins();
    }
    if (tab === "profile") stopProfile = mountPluginProfile(panel, controller.setup);
  }

  function addTab(tab: PluginTab, parent: HTMLElement, key: string) {
    const control = doc.createElement("button");
    control.type = "button";
    control.dataset.pluginTab = key;
    control.setAttribute("role", "tab");
    control.setAttribute("aria-selected", "false");
    control.tabIndex = -1;
    if (typeof tab === "string") control.addEventListener("click", () => select(tab), {signal});
    else control.onclick = () => select(tab);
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

  for (const tab of tabs) addTab(tab, bar, tab);
  const more = element("span");
  bar.append(more);
  let tabId = 0;
  const showTabs = slotList<true>(more, slots, "plugins.tab", (item, host) => {
    const {control, panel} = addTab(item, host, "extra-" + ++tabId);
    control.textContent = item.title || item.id;
    return () => {
      control.onclick = null;
      const focused = control === doc.activeElement || panel.contains(doc.activeElement);
      if (!panel.hidden && !signal.aborted) select("installed");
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
    const panel = panels.get("workspace")?.panel;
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

  function labels() {
    title.textContent = t("nav.plugins");
    intro.textContent = t("plugins.intro");
    back.setAttribute("aria-label", t("plugins.back"));
    back.title = t("plugins.back");
    heading.textContent = t("pluginSettings.title");
    extensions.textContent = t("pluginSettings.extensions");
    listSize.divider.setAttribute("aria-label", t("pluginSettings.resize"));
    filter.placeholder = t("pluginSettings.filter");
    filter.setAttribute("aria-label", filter.placeholder);
    empty.textContent = t("pluginSettings.noMatch");
    summary.textContent = t("settings.plugins.hostInventory");
    refresh.textContent = t("tasks.refresh");
    for (const {page, button, label, hint} of entries) {
      label.textContent = t("pluginSettings." + page);
      button.title = hint.textContent = t("pluginSettings." + page + ".summary");
    }
    filterSettings();
    for (const button of bar.querySelectorAll<HTMLButtonElement>(":scope > button")) button.textContent = t("plugins." + button.dataset.pluginTab);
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
      lifetime.abort();
      drag.cancel();
      workspaceActions?.abort();
      stopModel();
      stopConfigs?.();
      stopSetup();
      stopProfile?.();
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
