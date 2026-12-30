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
import { pluginArtwork } from "./plugin-artwork.ts";
import { icon } from "../primitives/icon.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { HOST_PLUGIN_PAGE_SIZE, readHostPlugins, type HostPluginPage } from "../models/plugin-catalog.ts";

const NS = "http://www.w3.org/2000/svg";
const MINE_WIDTH_MIN = 228;
const MINE_WIDTH_MAX = 320;
const BUILTIN_PAGES = ["subagent", "search", "loop", "shell", "titles"] as const;
type AuxiliaryRow = "enhancements" | "custom-indexes" | "workspace" | "profile";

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

  function addEntry(parent: HTMLElement, artwork: SVGSVGElement, title = "") {
    const row = element("span", "", "rsi-mine-entry-row");
    const entry = element("button", "", "rsi-mine-entry-btn");
    entry.type = "button";
    const tile = element("span", "", "rsi-mine-entry-icon");
    const label = element("span", title, "rsi-mine-entry-label");
    tile.append(artwork);
    const arrow = icon(doc, "chevron-right");
    arrow.classList.add("rsi-mine-entry-chevron");
    entry.append(tile, label, arrow);
    row.append(entry);
    parent.append(row);
    return {row, button:entry, label};
  }

  function experimentalArtwork(kind: AuxiliaryRow | "mcp" | "diagnostics"): SVGSVGElement {
    if (kind === "enhancements") return icon(doc, "role-sparkle");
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
    } else {
      add("path", { d: "M11 4.2L16.4 6.4V10.8C16.4 14.2 14.1 16.9 11 17.8C7.9 16.9 5.6 14.2 5.6 10.8V6.4L11 4.2Z", fill: "#658EFF" });
      add("path", { d: "M8.7 11.1L10.3 12.7L13.5 9.4", stroke: "#fff", "stroke-width": "1.5", "stroke-linecap": "round", "stroke-linejoin": "round" });
    }
    return svg;
  }

  function createSettingsRow(page: PluginPage, parent: HTMLElement) {
    const artwork = page === "mcp" || page === "diagnostics" ? experimentalArtwork(page) : icon(doc, pageArtwork[page]);
    const {button:btn, label} = addEntry(parent, artwork);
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
    key: AuxiliaryRow,
    onClick: (btn: HTMLButtonElement) => void,
    tabKey?: SubPluginView,
    parent = experimentalMain,
  ) {
    const {button:btn, label} = addEntry(parent, experimentalArtwork(key));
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
    const {button:entry,label} = addEntry(experimentalExtras, icon(doc,"role-sparkle"));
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
  let currentEntry: HTMLButtonElement | undefined;
  const officialList = element("div", "", "rsi-mine-entries");
  officialList.id = "rsi-official-connectors";
  const connectorEntries = CONNECTOR_CATALOG.map(id => {
    const {button:btn, label} = addEntry(officialList, connectorArtwork(doc, id));
    btn.dataset.auxRow = "connector-" + id;
    btn.addEventListener("click", () => {
      openSubView("connectors",btn);
      connectors?.official(id,connectorArtwork(doc,id));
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
      const pinned = selected >= initialCount;
      const limit = pinned ? Math.max(0, initialCount - 1) : initialCount;
      const count = rows.length - limit - Number(pinned);
      setHidden(more, !!query || !count);
      if (!more.hidden) {
        const label = expanded ? t("plugins.mineCollapse") : t("plugins.mineExpandMore", {count});
        if (more.textContent !== label) more.textContent = label;
      }
      let visible = false;
      for (const [i, entry] of rows.entries()) {
        const show = query ? matchesEntry(entry.button, query) : expanded || i < limit || i === selected;
        setHidden(entry.button.parentElement!, !show);
        visible ||= show;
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

  const groups = [
    {group:installedGroup, list:contributed},
    {group:builtinGroup, list:builtinGroup},
    {group:connectorsGroup, list:customList, more:disclosure(officialList, connectorEntries, 6)},
    {group:experimentalGroup, list:experimentalMain,
      more:disclosure(experimentalExtras, [profileAux, timelineEntry, translationEntry, searchEntry, ...cards], 0)},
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
  const sectionRefresh: Partial<Record<SubPluginView, () => void>> = {
    enhancements: () => enhancements?.refresh(),
    workspace: () => void controller.refreshWorkspacePlugins(),
    connectors: () => void connectors?.reload(),
  };

  function syncHeaderRefresh() {
    const busy = inventoryMessage === "plugin.state.loading" && !(activeSubView && sectionRefresh[activeSubView]);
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
      const {row, button:btn} = addEntry(customList, icon(doc, pluginArtwork.default), server.id);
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
      settings = {entry, ...mountPluginSettings(detail, page, controller, slots, back, handles)};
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
    const {button:row} = addEntry(host, icon(doc, pluginArtwork.default), itemTitle);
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
    clearSearch.title = t("nav.searchClear");
    clearSearch.setAttribute("aria-label", clearSearch.title);
    empty.textContent = t("plugins.mineSearchEmpty");
    emptyTitle.textContent = t("plugins.mineSelectTitle");
    emptyHint.textContent = t("plugins.mineSelectHint");
    summaryLabel.textContent = t("settings.plugins.hostInventory");
    refresh.textContent = t("tasks.refresh");
    for (const {page, button: btn, label, hint} of entries) {
      label.textContent = page === "mcp" ? t("plugins.connectors") : t("pluginSettings." + page);
      btn.title = hint.textContent = t("pluginSettings." + page + ".summary");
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
