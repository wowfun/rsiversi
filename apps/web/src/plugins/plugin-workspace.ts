import type { PluginDestination } from "../kernel/module-loader.ts";
import { tabList } from "../primitives/tab-list.ts";
import { mountPluginProfile } from "./plugin-profile.ts";
import { mountPluginEnhancements } from "./plugin-enhancements.ts";
import { focusPluginDetail, mountPluginConfig, mountPluginDetail } from "./plugin-detail.ts";
import type { Server } from "../models/mcp-servers.ts";
import { mountMcpSettings } from "./plugin-mcp.ts";
import { mountPackageMarket } from "./plugin-market.ts";
import { pluginControls } from "./plugin-configuration.ts";
import { mountPluginSettings, pageArtwork, type PluginPage } from "./plugin-settings.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { createSlotRefresh, type RegisteredSlotContribution, type SlotRegistry } from "../kernel/slots.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { slotList } from "./slot-list.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { HOST_PLUGIN_PAGE_SIZE, type HostPluginPage } from "../models/setup-store.ts";

const NS = "http://www.w3.org/2000/svg";
const MINE_WIDTH_MIN = 228;
const MINE_WIDTH_MAX = 320;

const BUILTIN_PAGES: readonly PluginPage[] = ["subagent", "search", "loop", "shell", "titles"];

function createEmptyIllustration(doc: Document): SVGSVGElement {
  const svg = doc.createElementNS(NS, "svg");
  svg.setAttribute("viewBox", "0 0 148 148");
  svg.setAttribute("fill", "none");
  svg.setAttribute("aria-hidden", "true");
  const specs: readonly [string, string, string?][] = [
    ["M13.5667 63.5171C9.86666 43.1671 25.2833 24.0505 47.4833 22.8171C69.6833 21.5838 82.0167 38.8505 83.8667 59.2005C85.7167 79.5505 69.6833 93.7338 47.4833 94.3505C25.2833 94.9671 17.2667 83.8671 13.5667 63.5171Z", "var(--rsi-illustration-background)", "translate(-6 0)"],
    ["M70.3 55.5003C88.1833 44.4003 116.55 56.117 130.117 74.617C144.917 94.9669 134.433 117.167 114.083 122.1C93.1167 127.65 69.0667 117.167 64.1333 98.0503C59.2 80.167 57.35 64.1336 70.3 55.5003Z", "var(--rsi-illustration-background)"],
    ["M75.2333 135.05C97.3707 135.05 115.317 133.945 115.317 132.583C115.317 131.221 97.3707 130.116 75.2333 130.116C53.0959 130.116 35.15 131.221 35.15 132.583C35.15 133.945 53.0959 135.05 75.2333 135.05Z", "var(--rsi-illustration-shadow)"],
    ["M24.5573 44.4634L38.5252 42.0005L37.9898 38.964C37.1027 33.9332 40.4621 29.1354 45.493 28.2483C50.5238 27.3613 55.3216 30.7207 56.2087 35.7516L56.7441 38.788L69.4974 36.5393C73.5219 35.8297 77.3603 38.5173 78.0699 42.5419L80.6399 57.117L77.6034 57.6525C72.5726 58.5395 69.2131 63.3373 70.1002 68.3682C70.9873 73.399 75.7851 76.7585 80.8159 75.8714L83.8524 75.336L87.172 94.1622C87.8816 98.1868 85.194 102.025 81.1694 102.735L66.5943 105.305L66.0589 102.268C65.1718 97.2374 60.374 93.878 55.3431 94.7651C50.3123 95.6521 46.9528 100.45 47.8399 105.481L48.3753 108.517L36.2294 110.659C32.2048 111.369 28.3664 108.681 27.6568 104.656L24.9797 89.4739L21.9432 90.0093C16.9124 90.8964 12.1146 87.537 11.2275 82.5061C10.3404 77.4752 13.6999 72.6775 18.7307 71.7904L21.7672 71.255L18.5547 53.036C17.8451 49.0115 20.5328 45.1731 24.5573 44.4634Z", "var(--rsi-illustration-backing)"],
    ["M61.6667 56.7342H73.3834V53.0342C73.3834 47.9257 77.5249 43.7842 82.6334 43.7842C87.7419 43.7842 91.8834 47.9257 91.8834 53.0342V56.7342H108.533C112.62 56.7342 115.933 60.0475 115.933 64.1342V77.7008H119.633C124.742 77.7008 128.883 81.8424 128.883 86.9508C128.883 92.0593 124.742 96.2008 119.633 96.2008H115.933V112.234C115.933 116.321 112.62 119.634 108.533 119.634H93.1167V115.934C93.1167 110.826 88.9752 106.684 83.8667 106.684C78.7582 106.684 74.6167 110.826 74.6167 115.934V119.634H61.6667C57.5801 119.634 54.2667 116.321 54.2667 112.234V97.4342H50.5667C45.4582 97.4342 41.3167 93.2926 41.3167 88.1842C41.3167 83.0757 45.4582 78.9342 50.5667 78.9342H54.2667V64.1342C54.2667 60.0475 57.5801 56.7342 61.6667 56.7342Z", "var(--rsi-illustration-surface)"],
    ["M101.75 75.8496H68.45C67.4283 75.8496 66.6 76.6779 66.6 77.6996C66.6 78.7213 67.4283 79.5496 68.45 79.5496H101.75C102.772 79.5496 103.6 78.7213 103.6 77.6996C103.6 76.6779 102.772 75.8496 101.75 75.8496Z", "var(--rsi-illustration-detail)"],
    ["M94.35 72.7666H93.1167C91.4138 72.7666 90.0334 74.1471 90.0334 75.8499V79.5499C90.0334 81.2528 91.4138 82.6333 93.1167 82.6333H94.35C96.0529 82.6333 97.4334 81.2528 97.4334 79.5499V75.8499C97.4334 74.1471 96.0529 72.7666 94.35 72.7666Z", "var(--rsi-illustration-detail)"],
    ["M101.75 91.2666H68.45C67.4283 91.2666 66.6 92.0949 66.6 93.1166C66.6 94.1383 67.4283 94.9666 68.45 94.9666H101.75C102.772 94.9666 103.6 94.1383 103.6 93.1166C103.6 92.0949 102.772 91.2666 101.75 91.2666Z", "var(--rsi-illustration-detail)"],
    ["M77.7 88.1836H76.4667C74.7638 88.1836 73.3834 89.564 73.3834 91.2669V94.9669C73.3834 96.6698 74.7638 98.0503 76.4667 98.0503H77.7C79.4029 98.0503 80.7834 96.6698 80.7834 94.9669V91.2669C80.7834 89.564 79.4029 88.1836 77.7 88.1836Z", "var(--rsi-illustration-detail)"],
    ["M104.049 27.6679L108.271 26.7704L107.886 24.9609C107.391 22.6289 108.879 20.3367 111.211 19.841C113.543 19.3454 115.835 20.8339 116.331 23.1659L116.716 24.9755L120.938 24.078C122.937 23.6531 124.902 24.9289 125.327 26.9278L126.224 31.1502L124.414 31.5348C122.083 32.0305 120.594 34.3227 121.09 36.6546C121.585 38.9866 123.877 40.4752 126.209 39.9795L128.019 39.5949L128.916 43.8172C129.341 45.8162 128.066 47.7807 126.067 48.2056L109.177 51.7955C107.178 52.2204 105.214 50.9447 104.789 48.9457L103.891 44.7233L105.701 44.3387C108.033 43.843 109.521 41.5508 109.026 39.2189C108.53 36.8869 106.238 35.3984 103.906 35.894L102.096 36.2787L101.199 32.0563C100.774 30.0574 102.05 28.0928 104.049 27.6679Z", "var(--rsi-illustration-detail)"],
    ["M88.8 13.5664L89.725 17.5747L93.7334 18.4997L89.725 19.4247L88.8 23.4331L87.875 19.4247L83.8667 18.4997L87.875 17.5747L88.8 13.5664Z", "var(--rsi-illustration-detail)"],
    ["M135.667 58.584L136.407 62.1607L139.983 62.9007L136.407 63.6406L135.667 67.2173L134.927 63.6406L131.35 62.9007L134.927 62.1607L135.667 58.584Z", "var(--rsi-illustration-detail)"],
    ["M17.8833 111.616L18.7467 115.686L22.8167 116.55L18.7467 117.413L17.8833 121.483L17.02 117.413L12.95 116.55L17.02 115.686L17.8833 111.616Z", "var(--rsi-illustration-detail)"],
  ];
  for (const [d, fill, transform] of specs) {
    const path = doc.createElementNS(NS, "path");
    path.setAttribute("d", d);
    path.setAttribute("fill", fill);
    if (transform) path.setAttribute("transform", transform);
    svg.append(path);
  }
  return svg;
}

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
  const {element, button} = pluginControls(doc);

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
  const installThirdPartyBtn = doc.createElement("button");
  installThirdPartyBtn.type = "button";
  installThirdPartyBtn.className = "rsi-plugins-add-item";
  const installThirdPartyTitle = doc.createElement("strong");
  const installThirdPartyDesc = doc.createElement("small");
  installThirdPartyBtn.append(installThirdPartyTitle, installThirdPartyDesc);
  installThirdPartyBtn.addEventListener("click", () => {
    addMenu.hidePopover();
    void openDiscover(true);
  }, {signal});
  const addMenuExtra = doc.createElement("div");
  const addConnector = button("",()=>{addMenu.hidePopover();void openNewServer();},"rsi-plugins-add-item");
  addMenu.append(installThirdPartyBtn, addConnector, addMenuExtra);
  addMenu.addEventListener("beforetoggle", event => {
    if (event.newState === "open") {
      const rect = addGroup.getBoundingClientRect();
      addMenu.style.top = Math.min(rect.bottom + 4, (doc.defaultView?.innerHeight ?? 900) - 180) + "px";
      addMenu.style.left = Math.max(8, rect.right - 320) + "px";
    }
  }, {signal});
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
  let installedItemCount = 0;

  const rail = element("nav", "", "rsi-mine-rail");
  const searchWrap = element("div", "", "rsi-mine-search-wrap");
  const field = element("label", "", "rsi-mine-search");
  const filter = element("input");
  filter.type = "search";
  field.append(icon(doc, "search-sm"), filter);
  searchWrap.append(field);

  const groupsScroll = element("div", "", "rsi-mine-groups");
  const shortcuts = element("div", "", "rsi-plugin-shortcuts");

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

  // 2) Built-in group (Shell, Agent loop, Subagent, Web search and fetch)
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
  experimentalGroup.append(experimentalHead);

  const empty = element("p", "", "rsi-muted-note");
  empty.setAttribute("role", "status");
  empty.hidden = true;

  function makeRailSwitch(initial:boolean, onToggle:(next:boolean)=>Promise<void>) {
    const sw = element("button", "", "rsi-mine-switch");
    sw.type = "button";
    sw.setAttribute("role", "switch");
    sw.setAttribute("aria-checked",String(initial));
    sw.onclick = async () => {
      sw.disabled = true;
      try {await onToggle(sw.getAttribute("aria-checked") !== "true");}
      finally {sw.disabled = false;}
    };
    return sw;
  }

  function appendMobileChevron(rowWrap: HTMLElement) {
    const chev = icon(doc, "chevron-right");
    chev.classList.add("rsi-mine-entry-chevron");
    rowWrap.append(chev);
  }

  function experimentalArtwork(kind: string): SVGSVGElement {
    const svg = doc.createElementNS(NS, "svg");
    svg.setAttribute("viewBox", "0 0 22 22");
    svg.setAttribute("fill", "none");
    svg.setAttribute("aria-hidden", "true");
    svg.classList.add("rsi-icon");
    const add = (tag: string, attrs: Record<string, string>) => {
      const el = doc.createElementNS(NS, tag);
      for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
      svg.append(el);
    };
    if (kind === "mcp") {
      add("path", { d: "M9.4 12.6L12.6 9.4", stroke: "#658EFF", "stroke-width": "1.8", "stroke-linecap": "round" });
      add("path", { d: "M8.3 15.8L6.2 13.7C5.1 12.6 5.1 10.8 6.2 9.7L8.5 7.4C9.6 6.3 11.4 6.3 12.5 7.4", stroke: "#658EFF", "stroke-width": "1.8", "stroke-linecap": "round" });
      add("path", { d: "M13.7 6.2L15.8 8.3C16.9 9.4 16.9 11.2 15.8 12.3L13.5 14.6C12.4 15.7 10.6 15.7 9.5 14.6", stroke: "#658EFF", "stroke-width": "1.8", "stroke-linecap": "round" });
    } else if (kind === "diagnostics") {
      add("path", { d: "M5 11.5V10.5M8 14V8M11 16V6M14 13.5V8.5M17 11.8V10.2", stroke: "#539CFA", "stroke-width": "1.8", "stroke-linecap": "round" });
    } else if (kind === "custom-indexes") {
      add("rect", { x: "4.5", y: "4.5", width: "5.2", height: "5.2", rx: "1.2", fill: "#539CFA" });
      add("rect", { x: "11.5", y: "4.5", width: "5.2", height: "5.2", rx: "1.2", fill: "#539CFA" });
      add("rect", { x: "4.5", y: "11.5", width: "5.2", height: "5.2", rx: "1.2", fill: "#539CFA" });
      add("path", { d: "M14.1 11.6V16.6M11.6 14.1H16.6", stroke: "#539CFA", "stroke-width": "1.8", "stroke-linecap": "round" });
    } else if (kind === "workspace") {
      add("rect", { x: "4.5", y: "4.5", width: "13", height: "13", rx: "3.2", fill: "#658EFF" });
      add("circle", { cx: "8.6", cy: "8.4", r: "1.3", fill: "#fff" });
      add("circle", { cx: "8.6", cy: "13.8", r: "1.3", fill: "#fff" });
      add("circle", { cx: "13.6", cy: "10.2", r: "1.3", fill: "#fff" });
      add("path", { d: "M8.6 9.5V12.7M8.6 11.2C11.2 11.2 13.6 11.2 13.6 10.2", stroke: "#fff", "stroke-width": "1.3", "stroke-linecap": "round" });
    } else if (kind === "profile") {
      add("path", { d: "M11 4.2L16.4 6.4V10.8C16.4 14.2 14.1 16.9 11 17.8C7.9 16.9 5.6 14.2 5.6 10.8V6.4L11 4.2Z", fill: "#658EFF" });
      add("path", { d: "M8.7 11.1L10.3 12.7L13.5 9.4", stroke: "#fff", "stroke-width": "1.5", "stroke-linecap": "round", "stroke-linejoin": "round" });
    } else {
      add("path", { d: "M5.5 9.2H8.1L11.8 6.2V15.8L8.1 12.8H5.5C4.9 12.8 4.5 12.4 4.5 11.8V10.2C4.5 9.6 4.9 9.2 5.5 9.2Z", fill: "#539CFA" });
      add("path", { d: "M14.2 8.6C15.1 9.5 15.1 12.5 14.2 13.4M16.3 6.8C18 8.6 18 13.4 16.3 15.2", stroke: "#539CFA", "stroke-width": "1.6", "stroke-linecap": "round" });
    }
    return svg;
  }

  function createSettingsRow(page: PluginPage, parent: HTMLElement) {
    const rowWrap = element("div", "", "rsi-mine-entry-row");
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-mine-entry-btn";
    btn.dataset.settingsPage = page;
    if (page === "mcp") {
      btn.dataset.pluginTab = "connectors";
      btn.setAttribute("aria-selected", "false");
    }
    const tile = doc.createElement("span");
    tile.className = "rsi-plugin-card-icon";
    tile.append(page === "mcp" || page === "diagnostics" ? experimentalArtwork(page) : icon(doc, pageArtwork[page]));
    const label = doc.createElement("span");
    label.className = "rsi-plugin-card-title";
    const hint = doc.createElement("small");
    hint.className = "rsi-plugin-card-desc";
    label.id = "rsi-plugin-" + page + "-label";
    hint.id = "rsi-plugin-" + page + "-hint";
    btn.setAttribute("aria-labelledby", label.id);
    btn.setAttribute("aria-describedby", hint.id);
    btn.append(tile, label, hint);
    btn.addEventListener("click", event => openSettings(page, btn, event.detail === 0), {signal});
    rowWrap.append(btn);
    appendMobileChevron(rowWrap);
    parent.append(rowWrap);
    return {page, rowWrap, button: btn, label, hint};
  }

  function createAuxExperimentalRow(
    key: string,
    glyph: WorkbenchIcon,
    onClick: (btn: HTMLButtonElement) => void,
    tabKey?: SubPluginView,
  ) {
    const rowWrap = element("div", "", "rsi-mine-entry-row");
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-mine-entry-btn";
    btn.dataset.auxRow = key;
    if (tabKey) {
      btn.dataset.pluginTab = tabKey;
      btn.setAttribute("aria-selected", "false");
    }
    const tile = element("span", "", "rsi-mine-entry-icon");
    tile.append(glyph === "plugin-artwork-default" ? experimentalArtwork(key) : icon(doc, glyph));
    const label = element("span", "", "rsi-mine-entry-label");
    btn.append(tile, label);
    btn.addEventListener("click", () => onClick(btn), {signal});
    rowWrap.append(btn);
    appendMobileChevron(rowWrap);
    return {rowWrap, button: btn, label};
  }

  const builtinEntries = BUILTIN_PAGES.map(page => createSettingsRow(page, builtinGroup));

  const experimentalTailGroup = element("div", "", "rsi-mine-group rsi-mine-exp-tail");
  const diagnosticsEntry = createSettingsRow("diagnostics", experimentalGroup);
  const connectorsEntry = createSettingsRow("mcp", experimentalTailGroup);
  const entries = [...builtinEntries, connectorsEntry, diagnosticsEntry];
  const indexesAux = createAuxExperimentalRow("custom-indexes", "plugin-artwork-default", btn => openFeature(btn,false));

  const featureTitle = element("h2");
  featureTitle.tabIndex = -1;
  const featureHelp = element("p","","rsi-muted-note rsi-plugin-hero-desc");
  const featureToggle = button("",()=>void setFeature());
  featureToggle.setAttribute("role","switch");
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
    featureToggle.textContent = t(enabled ? "settings.plugins.disable" : "settings.plugins.enable");
    featureToggle.setAttribute("aria-label",featureTitle.textContent);
    featureToggle.setAttribute("aria-checked",String(enabled));
    featureToggle.classList.toggle("rsi-btn-primary",!enabled);
    featureOpen.hidden = !enabled;
    featureOpen.textContent = t(featureIsConnectors ? "plugins.manageServers" : "plugins.discover");
  }
  function openFeature(entry:HTMLButtonElement,isConnectors:boolean) {
    featureIsConnectors = isConnectors;
    showFeature();
    const back = button(t("pluginSettings.back"),()=>{showOverview();entry.focus();},"rsi-btn-ghost rsi-plugin-back");
    back.prepend(icon(doc,"chevron-right"));
    const controls = element("div","","rsi-inline-row");
    controls.append(featureToggle,featureOpen);
    const hero = element("section","","rsi-plugin-hero");
    const heading = element("div","","rsi-plugin-heading");
    heading.append(featureTitle,controls);
    hero.append(heading,featureHelp);
    subPanels.get("features")!.replaceChildren(back,hero);
    openSubView("features",entry,true);
  }
  async function setFeature() {
    featureToggle.disabled = true;
    try {
      if (featureIsConnectors) await controller.preferences.setOption("connectors_enabled",!connectorsEnabled);
      else await controller.preferences.setOption("custom_plugin_indexes",!customIndexesEnabled);
    } finally {
      featureToggle.disabled = false;
    }
  }

  async function openDiscover(addSource = false) {
    if (!customIndexesEnabled) {
      if (addSource) await controller.preferences.setOption("custom_plugin_indexes",true);
      else {
        addMenu.showPopover();
        installThirdPartyBtn.focus();
        return;
      }
    }
    if (signal.aborted || !customIndexesEnabled) return;
    selectTopTab("discover");
    if (addSource) market?.openSourceForm();
  }

  async function openNewServer() {
    if (!connectorsEnabled) await controller.preferences.setOption("connectors_enabled",true);
    if (signal.aborted || !connectorsEnabled) return;
    openSubView("connectors",addMcpServerBtn);
    connectors?.show("");
  }
  const workspaceAux = createAuxExperimentalRow("workspace", "plugin-artwork-default", btn => openSubView("workspace", btn), "workspace");
  const profileAux = createAuxExperimentalRow("profile", "plugin-artwork-default", btn => openSubView("profile", btn), "profile");
  const enhancementsAux = createAuxExperimentalRow("enhancements", "plugin-artwork-default", btn => openSubView("enhancements", btn), "enhancements");
  const auxRows = [enhancementsAux, indexesAux, profileAux, workspaceAux];

  function connectorArtwork(doc: Document, kind: string): SVGSVGElement {
    const ns = "http://www.w3.org/2000/svg";
    const svg = doc.createElementNS(ns, "svg");
    svg.setAttribute("viewBox", "0 0 20 20");
    svg.setAttribute("fill", "none");
    svg.setAttribute("aria-hidden", "true");
    svg.classList.add("rsi-icon");
    const add = (tag: string, attrs: Record<string, string>) => {
      const el = doc.createElementNS(ns, tag);
      for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
      svg.append(el);
    };
    if (kind === "feishu") {
      add("path", { d: "M3.5 6.2L10.4 9.5L16.5 5.4L14.2 13.8C13.8 15.1 12.4 15.8 11.1 15.3L4.4 12.5C3.5 12.1 3.1 11.1 3.5 10.2V6.2Z", fill: "#1456F0" });
      add("path", { d: "M3.5 6.2L11.2 11.2L6.7 13.5L3.5 9.8V6.2Z", fill: "#00D6B9" });
    } else if (kind === "wecom") {
      add("circle", { cx: "9.4", cy: "9.8", r: "5.4", stroke: "#267EF0", "stroke-width": "1.6" });
      add("circle", { cx: "14.4", cy: "13.6", r: "1.5", fill: "#00C777" });
      add("circle", { cx: "15.6", cy: "10.6", r: "1.1", fill: "#FFB800" });
    } else if (kind === "dingtalk") {
      add("path", { d: "M5.5 3.6L14.6 7.6C15.5 8 15.6 9.2 14.8 9.8L11.2 12.4L13.2 12.6L9.1 16.8L10.1 13.2L7.2 13L9.4 9.8L5.2 7.6L5.5 3.6Z", fill: "#0089FF" });
    } else if (kind === "tencentMeeting") {
      add("path", { d: "M3.2 12.8L6.6 7.4L10 11.6L13.4 7.4L16.8 12.8H14.2L12.6 10.2L10 13.3L7.4 10.2L5.8 12.8H3.2Z", fill: "#006EFF" });
    } else if (kind === "notion") {
      add("rect", { x: "3.5", y: "3.5", width: "13", height: "13", rx: "2.4", stroke: "currentColor", "stroke-width": "1.5" });
      add("path", { d: "M7.2 13.4V6.8L12.8 13.2V6.8", stroke: "currentColor", "stroke-width": "1.5", "stroke-linecap": "round", "stroke-linejoin": "round" });
    } else if (kind === "tencentDocs") {
      add("rect", { x: "4", y: "3.5", width: "12", height: "13", rx: "2.4", fill: "#1E6FFF" });
      add("path", { d: "M6.8 7.5H13.2M10 7.5V13.5", stroke: "#FFFFFF", "stroke-width": "1.7", "stroke-linecap": "round" });
    } else {
      add("circle", { cx: "10", cy: "10", r: "6", stroke: "#5E6AD2", "stroke-width": "1.6" });
      add("path", { d: "M6 12.5L12.5 6", stroke: "#5E6AD2", "stroke-width": "1.6", "stroke-linecap": "round" });
    }
    return svg;
  }

  const CONNECTOR_CATALOG = [
    "feishu",
    "wecom",
    "dingtalk",
    "tencentMeeting",
    "notion",
    "tencentDocs",
    "linear",
  ] as const;
  const CONNECTOR_VISIBLE_CAP = 6;
  let connectorsExpanded = false;
  const connectorEntries = CONNECTOR_CATALOG.map((id, idx) => {
    const rowWrap = element("div", "", "rsi-mine-entry-row");
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "rsi-mine-entry-btn";
    btn.dataset.auxRow = "connector-" + id;
    const tile = element("span", "", "rsi-mine-entry-icon");
    tile.append(connectorArtwork(doc, id));
    const label = element("span", "", "rsi-mine-entry-label");
    btn.append(tile, label);
    btn.addEventListener("click", () => {
      openSubView("connectors",btn);
      connectors?.official(id,connectorArtwork(doc,id));
    }, {signal});
    rowWrap.append(btn);
    appendMobileChevron(rowWrap);
    connectorsGroup.append(rowWrap);
    return {id, idx, rowWrap, button: btn, label};
  });
  const connectorsMoreBtn = doc.createElement("button");
  connectorsMoreBtn.type = "button";
  connectorsMoreBtn.className = "rsi-mine-more-btn";
  connectorsMoreBtn.setAttribute("aria-expanded", "false");
  connectorsMoreBtn.addEventListener("click", () => {
    connectorsExpanded = !connectorsExpanded;
    connectorsMoreBtn.setAttribute("aria-expanded", String(connectorsExpanded));
    syncConnectorsCap();
  }, {signal});
  const customList = element("div","","rsi-mine-custom");
  connectorsGroup.append(connectorsMoreBtn,customList);

  function syncConnectorsCap() {
    const searching = filter.value.trim().length > 0;
    const remaining = CONNECTOR_CATALOG.length - CONNECTOR_VISIBLE_CAP;
    for (const item of connectorEntries) {
      if (!searching && item.idx >= CONNECTOR_VISIBLE_CAP) {
        item.rowWrap.hidden = !connectorsExpanded;
        item.button.hidden = !connectorsExpanded;
      }
    }
    connectorsMoreBtn.hidden = searching || remaining <= 0;
    connectorsMoreBtn.textContent = connectorsExpanded
      ? t("plugins.mineCollapse")
      : t("plugins.mineExpandMore", {count: remaining});
  }

  shortcuts.append(builtinGroup, experimentalGroup, experimentalTailGroup);
  const experimentalMoreList = element("div", "", "rsi-mine-group rsi-mine-exp-more");
  for (const aux of auxRows) experimentalMoreList.append(aux.rowWrap);
  // Host inventory collapsible block (kept accessible at bottom of rail/detail when needed)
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

  groupsScroll.append(installedGroup, shortcuts, connectorsGroup, experimentalMoreList, empty);

  // Resizable separator (228..320px)
  const resizer = element("div", "", "rsi-mine-resizer");
  resizer.setAttribute("role", "separator");
  resizer.setAttribute("aria-orientation", "vertical");
  resizer.tabIndex = 0;
  resizer.setAttribute("aria-valuemin", String(MINE_WIDTH_MIN));
  resizer.setAttribute("aria-valuemax", String(MINE_WIDTH_MAX));
  resizer.setAttribute("aria-valuenow", String(mineWidth));
  function setMineWidth(next: number) {
    mineWidth = Math.max(MINE_WIDTH_MIN, Math.min(MINE_WIDTH_MAX, Math.round(next)));
    resizer.setAttribute("aria-valuenow", String(mineWidth));
    installedPanel?.style.setProperty("--mine-sidebar-width", `${mineWidth}px`);
  }
  resizer.addEventListener("keydown", event => {
    if (event.key === "Home") { event.preventDefault(); setMineWidth(MINE_WIDTH_MIN); }
    else if (event.key === "End") { event.preventDefault(); setMineWidth(MINE_WIDTH_MAX); }
    else if (event.key === "ArrowLeft") { event.preventDefault(); setMineWidth(mineWidth - 12); }
    else if (event.key === "ArrowRight") { event.preventDefault(); setMineWidth(mineWidth + 12); }
  }, {signal});
  resizer.addEventListener("pointerdown", event => {
    if (event.button !== 0) return;
    event.preventDefault();
    resizer.setPointerCapture(event.pointerId);
    const startX = event.clientX;
    const startW = mineWidth;
    const onMove = (e: PointerEvent) => setMineWidth(startW + (e.clientX - startX));
    const onUp = () => {
      resizer.removeEventListener("pointermove", onMove);
      resizer.removeEventListener("pointerup", onUp);
      resizer.removeEventListener("pointercancel", onUp);
    };
    resizer.addEventListener("pointermove", onMove);
    resizer.addEventListener("pointerup", onUp);
    resizer.addEventListener("pointercancel", onUp);
  }, {signal});

  rail.append(searchWrap, groupsScroll, resizer);

  // Right detail pane (`UnifiedPluginDetail` or `WorkspaceEmptyState`)
  const detailPane = element("div", "", "rsi-mine-detail-pane");
  const detailInner = element("div", "", "rsi-mine-detail-inner");
  const emptyState = element("div", "", "rsi-mine-empty-state");
  const emptySvg = createEmptyIllustration(doc);
  const emptyTitle = element("h3");
  const emptyHint = element("p");
  emptyState.append(emptySvg, emptyTitle, emptyHint);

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
  status.className = "rsi-plugin-status";
  detailPane.append(detailInner, status);

  let installedPanel: HTMLElement | undefined;

  function syncRailSelection(activeBtn?: HTMLButtonElement) {
    for (const row of rail.querySelectorAll<HTMLElement>(".rsi-mine-entry-row")) {
      row.classList.toggle("is-selected", Boolean(activeBtn && row.contains(activeBtn)));
    }
    for (const key of subViews) {
      const btn = rail.querySelector<HTMLButtonElement>(`[data-plugin-tab="${key}"]`);
      if (btn) btn.setAttribute("aria-selected", String(activeBtn === btn || activeSubView === key));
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
    previous?.entry.removeAttribute("aria-current");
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

  function serverRows(servers:Server[],active?:string) {
    const focused = customList.contains(doc.activeElement) ? (doc.activeElement as HTMLElement).closest<HTMLElement>("[data-server]")?.dataset.server : undefined;
    const focusedSwitch = doc.activeElement?.getAttribute("role") === "switch";
    customList.replaceChildren();
    for (const server of servers) {
      const row = element("div","","rsi-mine-entry-row");
      row.dataset.server = server.id;
      const btn = element("button","","rsi-mine-entry-btn");
      btn.type = "button";
      btn.dataset.auxRow = server.id;
      const tile = element("span","","rsi-mine-entry-icon");
      tile.append(icon(doc,"plugin-artwork-default"));
      btn.append(tile,element("span",server.id,"rsi-mine-entry-label"));
      btn.onclick = () => {openSubView("connectors",btn);connectors?.show(server.id);};
      const sw = makeRailSwitch(server.enabled, next => connectors!.toggle(server,next));
      sw.setAttribute("aria-label",server.id);
      row.append(btn,sw);
      appendMobileChevron(row);
      customList.append(row);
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
      update:serverRows,
      error(text) {notice.textContent = text; notice.hidden = false;},
      back() {showOverview(); connectorsEntry.button.focus();},
    });
  }

  function openSubView(view: SubPluginView, trigger?: HTMLButtonElement, focusHeading = false) {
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
        stopProfile = mountPluginProfile(panel, controller.setup);
      } else if (view === "enhancements") {
        enhancements = mountPluginEnhancements(panel, controller.setup, {
          openProfile: () => openSubView("profile", profileAux.button),
          openDiscover: () => void openDiscover(),
        });
      }
    } else {
      if (view === "workspace" && !workspaceActions) updateWorkspace();
      if (view === "enhancements") enhancements?.refresh();
    }
    syncRailSelection(trigger ?? rail.querySelector<HTMLButtonElement>(`[data-plugin-tab="${view}"]`) ?? undefined);
    if (focusHeading || (doc.defaultView?.innerWidth ?? 1024) < 768) {
      panel.querySelector<HTMLElement>("h2")?.focus();
    }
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
    entry.setAttribute("aria-current", "page");
    emptyState.hidden = true;
    detail.hidden = false;
    detailPane.scrollTop = 0;
    syncRailSelection(entry);
    function backToList() {
      showOverview();
      if (!entry.isConnected) summary.focus();
      else (entry.hidden ? filter : entry).focus();
    }
    if (typeof page === "string") {
      settings = {entry, ...mountPluginSettings(detail, page, controller.mux, slots, backToList, handles)};
      return;
    }

    const backBtn = button(t("pluginSettings.back"), backToList, "rsi-btn-ghost rsi-plugin-back");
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
      clearSelection() { if (active()) backToList(); },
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

  function applyFilter(query: string, row: HTMLButtonElement) {
    const match = !query || ((row.dataset.settingsPage ?? row.dataset.pluginEntry ?? row.dataset.auxRow ?? "") + " " + row.textContent)
      .toLowerCase().includes(query);
    const host = row.closest<HTMLElement>(".rsi-mine-entry-row") ?? row;
    host.hidden = !match;
    row.hidden = !match;
    return match;
  }

  function syncGroupVisibility() {
    const query = filter.value.trim().toLowerCase();
    const hasVisibleRow = (group: HTMLElement) =>
      group.querySelector<HTMLElement>("button[data-settings-page]:not([hidden]), button[data-plugin-entry]:not([hidden]), button[data-aux-row]:not([hidden])") !== null;
    installedGroup.hidden = installedItemCount === 0 || (query.length > 0 && !hasVisibleRow(installedGroup));
    builtinGroup.hidden = query.length > 0 && !hasVisibleRow(builtinGroup);
    connectorsGroup.hidden = !connectorsEnabled || (query.length > 0 && !hasVisibleRow(connectorsGroup));
    const anyExp = !query || hasVisibleRow(experimentalGroup) || hasVisibleRow(experimentalMoreList) || hasVisibleRow(experimentalTailGroup);
    experimentalGroup.hidden = !anyExp;
    experimentalMoreList.hidden = query.length > 0 && !hasVisibleRow(experimentalMoreList);
    experimentalTailGroup.hidden = query.length > 0 && !hasVisibleRow(experimentalTailGroup);
  }

  const showItems = slotList<true>(contributed, slots, "plugins.item", (item, host) => {
    const row = element("button", "", "rsi-mine-entry-btn");
    row.type = "button";
    const itemTitle = item.title || item.id;
    row.setAttribute("aria-label", itemTitle);
    row.dataset.pluginSection = item.pluginId;
    row.dataset.pluginEntry = item.id;
    row.onclick = () => openSettings(item, row);
    const tile = element("span", "", "rsi-plugin-card-icon");
    tile.append(icon(doc, "plugin-artwork-default"));
    const hint = element("small", "", "rsi-plugin-card-desc");
    row.append(tile, element("span", itemTitle, "rsi-plugin-card-title"), hint);
    host.append(row);
    const release = slots.mountContribution(item, hint, "summary:" + item.pluginId + ":" + item.id,
      {view: "summary"}, "root");
    applyFilter(filter.value.trim().toLowerCase(), row);
    return () => {
      const isSelected = settings?.entry === row;
      const focused = row === doc.activeElement || (isSelected && detail.contains(doc.activeElement));
      row.onclick = null;
      if (isSelected) showOverview();
      release();
      if (focused && !signal.aborted) filter.focus();
    };
  }, {
    arrangeWithSiblings(items) {
      installedItemCount = items.length;
      syncGroupVisibility();
    },
  });
  showItems(true);

  function filterSettings() {
    const query = filter.value.trim().toLowerCase();
    let anyMatch = false;
    for (const row of rail.querySelectorAll<HTMLButtonElement>("[data-settings-page], [data-plugin-entry], [data-aux-row]")) {
      if (applyFilter(query, row)) anyMatch = true;
    }
    syncConnectorsCap();
    syncGroupVisibility();
    empty.hidden = !query || anyMatch;
  }

  filter.addEventListener("input", filterSettings, {signal});
  filter.addEventListener("keydown", event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Enter") {
      event.preventDefault();
      Array.from(rail.querySelectorAll<HTMLButtonElement>("[data-settings-page],[data-plugin-entry],[data-aux-row]"))
        .find(row=>!row.closest("[hidden]"))?.click();
    } else if (event.key === "Escape" && filter.value) {
      event.preventDefault();
      event.stopPropagation();
      filter.value = "";
      filterSettings();
    }
  }, {signal});

  topRefresh.addEventListener("click", () => {
    if (selected === "discover") {
      panels.get("discover")?.panel.querySelector<HTMLButtonElement>(".rsi-market-header button")?.click();
    } else if (activeSubView === "enhancements") {
      enhancements?.refresh();
    } else if (activeSubView === "workspace") {
      void controller.refreshWorkspacePlugins();
    } else if (activeSubView === "connectors") {
      void connectors?.reload();
    } else {
      status.open = true;
      void loadInventory(installedPage?.offset ?? 0);
      status.scrollIntoView({block:"nearest"});
    }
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
    screen.dataset.activeTopTab = typeof tab === "string" ? tab : "extra";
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

  function labels() {
    title.textContent = t("nav.plugins");
    topRefreshLabel.textContent = t("tasks.refresh");
    topRefresh.setAttribute("aria-label", t("tasks.refresh"));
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
    empty.textContent = t("plugins.mineSearchEmpty");
    emptyTitle.textContent = t("plugins.mineSelectTitle");
    emptyHint.textContent = t("plugins.mineSelectHint");
    summaryLabel.textContent = t("settings.plugins.hostInventory");
    refresh.textContent = t("tasks.refresh");
    for (const {page, button: btn, label, hint} of entries) {
      label.textContent = page === "mcp" ? t("plugins.connectors") : t("pluginSettings." + page);
      btn.title = hint.textContent = t("pluginSettings." + page + ".summary");
    }
    for (const item of connectorEntries) {
      item.label.textContent = t("plugins.connector." + item.id);
      item.button.setAttribute("aria-label", item.label.textContent);
    }
    syncConnectorsCap();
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
    if (activeSubView === "features") showFeature();
  }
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
      const entry = target.kind === "section" ? entryFor(target.sectionId, target.entryId) :
        target.kind === "item" ? entries.find(row => row.page === target.id)?.button : undefined;
      if (!entry) return showOverview();
      if (entry.hidden && filter.value) {
        filter.value = "";
        filterSettings();
      }
      if (entry.closest("[hidden]")) return showOverview();
      entry.click();
    },
    dispose() {
      lifetime.abort();
      workspaceActions?.abort();
      stopFeatures();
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
