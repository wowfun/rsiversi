import { createdTask, scheduleCard } from "../features/conversation/schedule-card.ts";
import type { ScheduleLink } from "../models/schedule.ts";
import { appendEntry, flatEntries, type EntryList } from "../models/conversation-entries.ts";
import type { createTrajectoryView, mountRecord } from "../features/conversation/trajectory-view.ts";
import { copyButton } from "../features/conversation/copy-button.ts";
import { createUsageControls } from "../features/conversation/usage-controls.ts";
import { workspacePathHex } from "../features/files/file-path.ts";
import { createFileActions, fileMentions, renderPresentedFiles, type PresentedFilesView } from "../features/conversation/presented-files.ts";
import { mountPresentations } from "./presentations.ts";
import { createPanelDetails } from "../features/conversation/panel-activity.ts";
import { changedFilesCard, showComparisonCounts, showTotals } from "../features/conversation/changed-files-card.ts";
import { createTodoDock, previousTodos } from "../features/composer/todo-dock.ts";
import { mountHistoryDocument, planCard, noticeLabel, renderNotice, writtenPlan, type OpenHistory } from "../features/conversation/plan-view.ts";
import { createTabHostPool } from "../kernel/tab-host.ts";
import { createInspectorTabs, inspectorKey, inspectorTabTitle, mountInspectorStart, renameTerminalTitle } from "./inspector-tabs.ts";
import { createInteractionCards } from "./interaction-cards.ts";
import { createSettingsLauncher, settingsOnboarding } from "./settings-launcher.ts";
import { singleRootSlot } from "./single-root-slot.ts";
import { createDesktopMenu } from "./desktop-menu.ts";
import { workspaceSwitcher } from "./workspace-switcher.ts";
import { agentPresetPicker, mountPresetLabel } from "./agent-preset-picker.ts";
import { createReadingWidthController } from "../features/conversation/reading-width.ts";
import { createMessageSlots, focusCopy, releaseGallery, releaseMessage, releaseUser, type MessageRow } from "../features/conversation/message-slots.ts";
import { entryMenu, registerConversationMenu } from "../features/entry-menu.ts";
import { createConversationViews } from "../features/conversation/views.ts";
import { agentBreadcrumb, renderTurnTrigger, type AgentLocation } from "../features/conversation/session-activity.ts";
import type { createSideChat } from "../features/conversation/side-chat.ts";
import type { createToolDisclosure } from "../features/conversation/tool-output.ts";
import type { SessionMetrics } from "../models/usage.ts";
import { createSessionPanel } from "../features/conversation/session-panel.ts";
import {
  assembleConversationTurns,
  focusedStep,
  projectFoldedChatItems,
  turnOutcome,
  type AssembledTurn,
  type FoldedChatItem,
  type TurnTail,
  type FoldingPolicy,
} from "../features/conversation/process-folding.ts";
import { workDisclosures } from "../features/conversation/work-disclosure.ts";
import { createTurnOutlineRail } from "../features/conversation/turn-outline.ts";
import { createImageLightbox, imageThumbnail } from "../features/conversation/image-lightbox.ts";
import { createRichComposer, formatMention, mentionPath, type CommandClaim } from "../features/composer/rich-composer.ts";
import {
  createQuotePreviewController,
  renderUserContent,
} from "../features/composer/quote-preview.ts";
import { createModelMenu, createSearchableModelPicker, mountModelLabel } from "../features/composer/model-selection.ts";
import { showConfirmation } from "../features/composer/confirmation.ts";
import { createPermissionPresets } from "../features/composer/permission-presets.ts";
import { createWorkspaceBrowser, findSidebarControl } from "./workspace-browser.ts";
import { sidebarPanels, mountPluginPanel, type PluginPanel } from "./sidebar-panels.ts";
import { createActionCards } from "./action-cards.ts";
import { slotList } from "./slot-list.ts";
import { createTeamCommandRow, createTeamMode } from "../features/composer/team-mode.ts";
import { createInputQueue } from "./input-queue.ts";
import { createGoalBar } from "./goal-bar.ts";
import { createBackgroundJobs } from "./background-jobs.ts";
import { observeSession, type SessionObservations, type SessionPanelDetails } from "../models/session-observations.ts";
import type { ReviewView } from "./review-lines.ts";
import { mountWorkspaceFiles, syncPreviewTheme } from "./workspace-files.ts";
import type { WorkspaceFileSelection } from "./document-preview.ts";
import { createFileTransferManager } from "../features/files/file-drag.ts";
import { saveFilePicker } from "../features/files/file-actions.ts";
import {
  isSidebarBrowserEnabled,
  SIDEBAR_BROWSER_SHORTCUT_DEFAULTS,
  writeWebSidebarBrowserEnabled,
} from "../features/sidebar-browser/url.ts";
import {
  loadBrowserCheckpoints,
  saveBrowserCheckpoints,
} from "../features/sidebar-browser/navigation.ts";
import type { SidebarBrowserPaneHandle } from "../features/sidebar-browser/sidebar-browser.ts";
import { createHistorySearch } from "./history-search.ts";
import { createAttachmentRow, installFileDrop } from "./attachment-row.ts";
import { createQuotaNotice } from "./quota-notice.ts";
import { createArchiveAction } from "./archive-session.ts";
import { conversationTitle } from "../models/navigation.ts";
import { createUserText } from "../features/secret-mask/user-message.ts";
import { createLocalLauncher } from "../features/open-in-app/open-in-app.ts";
import { createContextMenu } from "../primitives/context-menu.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { bindInputModality } from "../primitives/input-modality.ts";
import { createPanelDrag, createSplitDivider, createWidthDivider } from "../primitives/inspector-divider.ts";
import { createVirtualList, nearListEnd, type VirtualListUpdateOptions } from "../primitives/virtual-list.ts";
import { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import {
  RIGHTBAR_DEFAULT_RATIO,
  RIGHTBAR_MIN,
  SIDEBAR_COLLAPSED,
  SIDEBAR_MIN,
  maxSidebarWidth,
  createDockStore,
  isGuideTab,
  maxInspectorWidth,
  pluginDockKey,
  primaryTabs,
  type DockFloatRect,
  rightDockTabDatasetValue,
  rightDockTabEquals,
  selectedDocument,
  type DockLayoutState,
  type RightDockTab,
  type BuiltinRightDockTab,
} from "../kernel/dockkit.ts";
import { deviceLocale, ensureLocaleLoaded, localeStore, setLocale, t, type LocaleCode } from "../kernel/i18n.ts";
import { ShortcutRegistry } from "../kernel/shortcuts.ts";
import type { SandboxFramePool } from "../kernel/plugin-sandbox-host.ts";
import { SlotRegistry, type RegisteredSlotContribution, type SlotName, type SlotOutletController } from "../kernel/slots.ts";
import { openWorkspacePicker } from "./workspace-picker.ts";

let pluginWorkspaceModulePromise: Promise<typeof import("./plugin-workspace.ts")> | undefined;
function loadPluginWorkspaceModule() {
  return (pluginWorkspaceModulePromise ??= import("./plugin-workspace.ts"));
}

let scheduleWorkspaceModulePromise: Promise<typeof import("./schedule-workspace.ts")> | undefined;
function loadScheduleWorkspaceModule() {
  return (scheduleWorkspaceModulePromise ??= import("./schedule-workspace.ts"));
}

let serviceExtensionsModulePromise: Promise<typeof import("./service-extensions.ts")> | undefined;
function loadServiceExtensionsModule() {
  return (serviceExtensionsModulePromise ??= import("./service-extensions.ts"));
}

let sidebarBrowserModulePromise: Promise<typeof import("../features/sidebar-browser/sidebar-browser.ts")> | undefined;
function loadSidebarBrowserModule() {
  return (sidebarBrowserModulePromise ??= import("../features/sidebar-browser/sidebar-browser.ts"));
}

let terminalPaneModulePromise: Promise<typeof import("../features/terminal/terminal-pane.ts")> | undefined;
function loadTerminalPaneModule() {
  return (terminalPaneModulePromise ??= import("../features/terminal/terminal-pane.ts"));
}

let remoteSettingsModCache: typeof import("./remote-settings.ts") | undefined;
let remoteSettingsModulePromise: Promise<typeof import("./remote-settings.ts")> | undefined;
function loadRemoteSettingsModule() {
  return (remoteSettingsModulePromise ??= import("./remote-settings.ts").then(mod => {
    remoteSettingsModCache = mod;
    return mod;
  }));
}

let settingsDialogBundlePromise: Promise<[typeof import("./settings-view.ts"), typeof import("./general-settings.ts")]> | undefined;
function loadSettingsDialogBundle() {
  void ensureLocaleLoaded("zh-CN");
  return (settingsDialogBundlePromise ??= Promise.all([
    import("./settings-view.ts"),
    import("./general-settings.ts"),
    loadRemoteSettingsModule(),
    loadPresetSettingsModule(),
  ]).then(([settingsMod, generalMod]) => [settingsMod, generalMod] as [typeof settingsMod, typeof generalMod]));
}

let toolOutputModCache: typeof import("../features/conversation/tool-output.ts") | undefined;
let toolOutputModPromise: Promise<typeof import("../features/conversation/tool-output.ts")> | undefined;
function loadToolOutputModule() {
  return (toolOutputModPromise ??= import("../features/conversation/tool-output.ts").then(mod => {
    toolOutputModCache = mod;
    return mod;
  }));
}

if (typeof window === "undefined" || import.meta.url.endsWith("/plugins/workbench-view.js")) {
  void loadToolOutputModule();
}

let trajectoryModCache: typeof import("../features/conversation/trajectory-view.ts") | undefined;
let trajectoryModPromise: Promise<typeof import("../features/conversation/trajectory-view.ts")> | undefined;
function loadTrajectoryViewModule() {
  return (trajectoryModPromise ??= import("../features/conversation/trajectory-view.ts").then(mod => {
    trajectoryModCache = mod;
    return mod;
  }));
}

let reviewLinesModCache: typeof import("./review-lines.ts") | undefined;
let reviewLinesModPromise: Promise<typeof import("./review-lines.ts")> | undefined;
function loadReviewLinesModule() {
  return (reviewLinesModPromise ??= import("./review-lines.ts").then(mod => {
    reviewLinesModCache = mod;
    return mod;
  }));
}

let sideChatModPromise: Promise<typeof import("../features/conversation/side-chat.ts")> | undefined;
function loadSideChatModule() {
  return (sideChatModPromise ??= import("../features/conversation/side-chat.ts"));
}

let sessionSurfacesModCache: typeof import("./session-surfaces-view.ts") | undefined;
let sessionSurfacesModPromise: Promise<typeof import("./session-surfaces-view.ts")> | undefined;
function loadSessionSurfacesModule() {
  return (sessionSurfacesModPromise ??= import("./session-surfaces-view.ts").then(mod => {
    sessionSurfacesModCache = mod;
    return mod;
  }));
}

let presetSettingsModCache: typeof import("./agent-preset-settings.ts") | undefined;
let presetSettingsModPromise: Promise<typeof import("./agent-preset-settings.ts")> | undefined;
function loadPresetSettingsModule() {
  return (presetSettingsModPromise ??= import("./agent-preset-settings.ts").then(mod => {
    presetSettingsModCache = mod;
    return mod;
  }));
}

if (typeof window === "undefined" || import.meta.url.endsWith("/plugins/workbench-view.js")) {
  void loadSessionSurfacesModule();
}

function matchesTrajectoryQuery(entry: ConversationEntry, query: RegExp): boolean {
  if (query.test(entry.text) || (entry.reasoning && query.test(entry.reasoning))
    || (entry.toolName && query.test(entry.toolName))) return true;
  if (entry.notice) {
    if (query.test(noticeLabel(entry))) return true;
    if (entry.notice.kind === "context" && query.test(t("history.source." + entry.notice.source))) return true;
  }
  const content = entry.toolResult?.content;
  return Array.isArray(content) && content.some(block => block?.type === "text"
    && typeof block.text === "string" && query.test(block.text));
}

function registerPluginSettingsLink(slots: SlotRegistry, open: () => void) {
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
import { createSignal, type Signal } from "../kernel/store.ts";
import { bindSystemThemeListener } from "../kernel/theme.ts";
import {
  WorkbenchController,
  isPublished, referencesReady,
  type ConversationEntry,
  type WorkbenchModelState,
  canReference,
} from "../models/session-store.ts";
import { modelDisplayName, modelRouteKey, type ModelRefWire } from "../models/setup-store.ts";
import { readSidebarWidth, saveSidebarWidth, submitDelivery } from "../models/client-preferences.ts";
import type { PublishedFileRef } from "../kernel/streaming-upload.ts";
import { reasoningBlock } from "./reasoning-body.ts";
import { renderedMarkdownPrefix, renderSafeMarkdown, streamMarkdown } from "./markdown.ts";
import { openFeedback } from "./message-feedback.ts";
import { transcriptClocks } from "./message-clock.ts";
import type { createSessionSurfacesCoordinator } from "./session-surfaces-view.ts";
import type { SettingsDialogController, SettingsTabId } from "./settings-view.ts";
import { installWorkbenchComposition } from "./core-factories.ts";

export interface MountedWorkbench {
  controller: WorkbenchController;
  slots: SlotRegistry;
  dock: ReturnType<typeof createDockStore>;
  bridge: DesktopBridgeClient;
  dispose(): void;
}

export function mountWorkbenchApp(
  root: HTMLElement,
  options?: {
    controller?: WorkbenchController;
    slots?: SlotRegistry;
    bridge?: DesktopBridgeClient;
    sandboxWin?: Window & typeof globalThis;
    sandboxPool?: SandboxFramePool;
    sandboxInitTimeoutMs?: number;
  },
): MountedWorkbench {
  const doc = root.ownerDocument;
  const boot = doc.documentElement.dataset.rsiPreferences;
  const controller = options?.controller ?? new WorkbenchController(undefined, boot ? JSON.parse(boot) : undefined);
  const syncLocale = () => setLocale(controller.preferences.store.getSnapshot().locale ?? deviceLocale);
  syncLocale();
  const slots = options?.slots ?? new SlotRegistry();
  const composition = installWorkbenchComposition(slots);
  function controls(name: SlotName, fallback: HTMLElement) {
    const host = doc.createElement("div");
    host.className = "rsi-contributed-controls";
    composition.handles[name]?.mountOutlet(host, {focusOnRemoval: () => fallback.focus()});
    return host;
  }
  const bridge = options?.bridge ?? new DesktopBridgeClient();
  controller.attachDesktopBridge(bridge);
  slots.setActiveSession(controller.store.getSnapshot().activeSessionId);
  const browserOrigin = typeof location !== "undefined" ? location.origin : undefined;
  let browserFeatureEnabled = isSidebarBrowserEnabled(bridge.isDesktop);
  let codingTools = controller.preferences.store.getSnapshot().coding_tools !== false;
  let cardsEnabled = controller.preferences.store.getSnapshot().action_cards_enabled !== false;
  const mountedBrowsers = new Map<string, { host: HTMLElement; handle: SidebarBrowserPaneHandle }>();
  const fileTransfers = createFileTransferManager(doc.defaultView!);

  const shortcuts = new ShortcutRegistry({ runtime: bridge.isDesktop ? "desktop" : "web" });
  const windowMenu = shortcuts.profile === "desktop:windows" || shortcuts.profile === "desktop:linux";
  const dock = createDockStore(typeof window !== "undefined" ? window.innerWidth : 1440, windowMenu);
  dock.selectSession(slots.activeSessionId);
  if (browserFeatureEnabled) dock.resetBrowserTabs(loadBrowserCheckpoints(browserOrigin));

  let settingsOpener: "configure-models" | "model-options" | "open-settings" | "application-menu" | HTMLElement = "open-settings";

  const shell = doc.createElement("div");
  shell.className = "rsi-workbench";

  const drawerScrim = doc.createElement("div");
  drawerScrim.className = "rsi-drawer-scrim";
  drawerScrim.hidden = true;
  drawerScrim.addEventListener("click", closeDrawer);

  const leftAside = doc.createElement("aside");
  leftAside.id = "rsi-navigation";
  leftAside.className = "rsi-pane-left quiet-scrollbars";
  leftAside.setAttribute("aria-label", t("nav.primaryNavigation"));
  leftAside.addEventListener("pointerenter", () => leftAside.classList.remove("quiet-scrollbars"));
  leftAside.addEventListener("pointerleave", () => leftAside.classList.add("quiet-scrollbars"));

  const mainArea = doc.createElement("main");
  mainArea.className = "rsi-pane-main";

  const panelArea = doc.createElement("main");
  panelArea.id = "rsi-main-panel";
  panelArea.className = "rsi-pane-main";
  panelArea.hidden = true;
  let activePanel: {opener: HTMLButtonElement; dispose(): void; showInstalled?(): void; showProfile?(): void} | undefined;

  const rightAside = doc.createElement("aside");
  rightAside.id = "rsi-inspector";
  rightAside.className = "rsi-pane-right";
  rightAside.setAttribute("aria-label", t("nav.workspaceInspector"));

  const inspectorDrag = createPanelDrag(doc,dock);
  const inspectorSize = createWidthDivider(rightAside, inspectorDrag.bind, {
    className: "rsi-inspector-divider", edge: "left", minimum: RIGHTBAR_MIN,
    resize(width) {
      rightAside.style.setProperty("--rsi-inspector-width", width + "px");
      inspectorSize.divider.style.right = width - 4 + "px";
    },
  });
  let sidebarWidth = readSidebarWidth();
  const sidebarSize = createWidthDivider(leftAside, inspectorDrag.bind, {
    className:"rsi-sidebar-divider", edge:"right", minimum:SIDEBAR_MIN,
    commit:saveSidebarWidth,
    resize(width) {
      sidebarWidth = width;
      leftAside.style.setProperty("--rsi-sidebar-width", width + "px");
      sidebarSize.divider.style.left = width - 4 + "px";
      syncInspectorWidth();
    },
  });
  function syncColumns() {
    const state = dock.store.getSnapshot();
    sidebarSize.divider.hidden = !state.leftOpen || state.sidebarMode === "drawer";
    if (!sidebarSize.divider.hidden) {
      sidebarSize.sync(maxSidebarWidth(window.innerWidth, state.rightOpen), sidebarWidth);
    }
    syncInspectorWidth();
  }
  function syncInspectorWidth() {
    const state = dock.store.getSnapshot();
    if (state.rightOpen && !state.isCompactViewport) {
      const sidebar = state.leftOpen ? sidebarWidth : windowMenu ? 0 : SIDEBAR_COLLAPSED;
      const viewport = window.innerWidth;
      inspectorSize.sync(maxInspectorWidth(viewport, sidebar), Math.round(viewport * RIGHTBAR_DEFAULT_RATIO));
    }
  }
  const overlayOutlet = doc.createElement("div");
  const showOverlay = slotList(overlayOutlet, slots, "shell.overlay",
    (item, host) => slots.mountContribution(item, host, `overlay:${item.pluginId}:${item.id}`, undefined, "root"));
  const bottom = singleRootSlot(composition.handles, "shell.bottom", doc.createElement("div"));
  const panes = doc.createElement("div");
  panes.className = "rsi-workbench-panes";
  panes.append(leftAside, sidebarSize.divider, mainArea, panelArea, inspectorSize.divider, rightAside);
  shell.append(panes, bottom.element, drawerScrim, overlayOutlet);
  root.replaceChildren(shell);
  bottom.show(true);
  showOverlay(true);

  const replacement = doc.createElement("header");
  replacement.className = "rsi-custom-header";
  const sharedHeader = doc.createElement("div");
  const sessionHeader = doc.createElement("div");
  replacement.append(sharedHeader, sessionHeader);
  sharedHeader.hidden = sessionHeader.hidden = replacement.hidden = true;
  const topbar = doc.createElement("header");
  topbar.className = "rsi-topbar";
  const conversationHeading = doc.createElement("h1");
  conversationHeading.id = "rsi-conversation-heading";
  conversationHeading.dir = "auto";
  const renameTitle = doc.createElement("button");
  renameTitle.type = "button";
  renameTitle.className = "rsi-session-rename";
  renameTitle.title = t("rename.title");
  renameTitle.onclick = renameActiveSession;
  const lineageHost = doc.createElement("div");
  lineageHost.className = "rsi-contributed-controls";
  const lineage = composition.handles["conversation.session.header.lineage"]?.mountOutlet(lineageHost, {
    visible:false, focusOnRemoval: () => (renameTitle.isConnected ? renameTitle : tools).focus(),
  });

  function activeSummary() {
    const state = controller.store.getSnapshot();
    return state.sessions.find(item => item.sessionId === state.activeSessionId) ??
      (state.activeSummary?.sessionId === state.activeSessionId ? state.activeSummary : undefined);
  }
  function renameActiveSession() {
    const {activeSessionId} = controller.store.getSnapshot();
    if (!activeSessionId || activeSummary()?.draftKind || !panelArea.hidden) {
      controller.store.setState(s => ({...s, lastError: t("rename.unavailable")}));
      return;
    }
    void import("./rename-session.ts").then(m => m.openRenameSession(shell, controller, activeSessionId, isCompositionKey));
  }

  let agentLocation: AgentLocation | undefined;
  function openAgent(location: AgentLocation) {
    const {agent} = location;
    agentLocation = location;
    void controller.selectSession(agent.sessionId);
  }

  function syncDocumentTitle() {
    const name = t("app.title");
    const summary = panelArea.hidden && controller.store.getSnapshot().activeSessionId ? activeSummary() : undefined;
    const title = summary?.title && !summary.draftKind ? summary.title + " — " + name : name;
    if (doc.title !== title) doc.title = title;
  }

  function renderConversationTitle() {
    syncDocumentTitle();
    const summary = activeSummary();
    const title = conversationTitle(summary?.title ?? null, summary?.draftKind);
    if (agentLocation) {
      const {agent,root,tree} = agentLocation;
      if (!conversationHeading.firstElementChild?.classList.contains("rsi-agent-path")) {
        conversationHeading.replaceChildren(agentBreadcrumb(doc, agentLocation,
          () => void controller.selectSession(agent.parentId), sibling => openAgent({agent:sibling,root,tree})));
      }
    } else if (summary?.draftKind) {
      if (conversationHeading.firstChild === renameTitle || conversationHeading.textContent !== title) conversationHeading.textContent = title;
    } else {
      if (renameTitle.textContent !== title) renameTitle.textContent = title;
      if (conversationHeading.firstChild !== renameTitle) conversationHeading.replaceChildren(renameTitle);
    }
    if (conversationHeading.title !== title) {
      lineage?.show(true, {lineageSessionId:slots.activeSessionId, displayTitle:title});
    }
    conversationHeading.title = title;
  }

  const errorBanner = doc.createElement("div");
  errorBanner.className = "rsi-error-banner";
  errorBanner.setAttribute("role", "alert");
  errorBanner.hidden = true;

  const transcript = doc.createElement("section");
  const clocks = transcriptClocks(transcript);
  transcript.id = "rsi-conversation-transcript";
  transcript.className = "rsi-transcript";
  transcript.setAttribute("aria-live", "polite");
  transcript.tabIndex = -1;
  const earlierHistory = doc.createElement("button");
  earlierHistory.type = "button";
  earlierHistory.className = "rsi-btn-ghost";
  earlierHistory.dataset.action = "earlier-history";
  earlierHistory.addEventListener("click", () => { void controller.loadEarlierHistory(); });
  transcript.append(earlierHistory);

  const trajectoryTools = doc.createElement("div");
  trajectoryTools.className = "rsi-trajectory-filter";
  const trajectoryFilter = doc.createElement("input");
  trajectoryFilter.type = "search";
  trajectoryFilter.className = "rsi-input";
  trajectoryFilter.setAttribute("aria-controls", transcript.id);
  const filterStatus = doc.createElement("span");
  filterStatus.setAttribute("role", "status");
  let trajectory: ReturnType<typeof createTrajectoryView> | undefined;
  let trajectoryQuery: RegExp | undefined;

  const surfaceStrip = doc.createElement("section");
  surfaceStrip.className = "rsi-surface-strip";
  surfaceStrip.dataset.slot = "session.surfaces.transcript_card";
  surfaceStrip.hidden = true;

  const interactionZone = doc.createElement("div");
  interactionZone.className = "rsi-interactions";
  interactionZone.hidden = true;

  const composerCard = doc.createElement("div");
  composerCard.className = "rsi-composer";
  composerCard.dataset.composerCard = "true";
  const autocompleteBox = doc.createElement("div");
  autocompleteBox.className = "rsi-autocomplete";

  const promptInput = doc.createElement("textarea");
  promptInput.className = "rsi-composer-input";
  promptInput.rows = 2;
  promptInput.name = "prompt";
  promptInput.spellcheck = false;
  promptInput.autocomplete = "off";
  let compositionTarget: EventTarget | null = null;

  const composerControls = doc.createElement("div");
  composerControls.className = "rsi-composer-bar";

  const leftComposerActions = doc.createElement("div");
  leftComposerActions.className = "rsi-composer-group";

  const addButton = doc.createElement("button");
  addButton.type = "button";
  addButton.className = "rsi-composer-icon";
  addButton.append(icon(doc, "add"));
  addButton.dataset.action = "composer-actions";

  const modelMenu = doc.createElement("div");
  modelMenu.className = "rsi-model-menu";
  modelMenu.popover = "auto";
  const modelStatus = doc.createElement("p");
  modelStatus.className = "rsi-muted-note rsi-model-status";
  modelStatus.setAttribute("role", "status");
  const labelSlot = composition.handles["conversation.input.model.label"];
  let currentRoutableModel: ModelRefWire | undefined;
  const searchableModelPicker = createSearchableModelPicker({
    doc,
    labels: labelSlot && {slots, handle:labelSlot},
    describeCached: ref => controller.setup.cachedDescription(modelRouteKey(ref)),
    displayNameFor: ref => modelDisplayName(controller.setup.store.getSnapshot().modelDisplayNames, ref),
    showBadges: false,
    searchThreshold: 4,
    showCheckmark: true,
    onSelect: ref => {
      const sameRoute = currentRoutableModel?.deployment === ref.deployment && currentRoutableModel.model === ref.model;
      modelActions.close(true, true);
      if (!sameRoute) applyComposerModelChange(ref, null);
    },
  });
  const modelButton = doc.createElement("button");
  modelButton.type = "button";
  modelButton.className = "rsi-btn-ghost rsi-model-trigger";
  const modelCaption = doc.createElement("span");
  const modelEffort = doc.createElement("span");
  modelEffort.className = "rsi-model-effort";
  const modelLabel = doc.createElement("span");
  modelLabel.className = "rsi-model-label";
  modelLabel.append(modelCaption, modelEffort);
  const teamMode = createTeamMode(
    doc, modelButton, modelMenu, composition.handles["conversation.input.model.teamIcon"],
    () => {
      const state = controller.store.getSnapshot();
      return state.activeSessionRunning || (activeTelemetry?.sessionId === state.activeSessionId
        ? (activeTelemetry.attempts ?? 0) > 0 : Boolean(state.lastTerminalTurn));
    },
    (enabled, revision) => executeSlash({id:"rsi.team.mode",name:"team"}, revision, enabled),
    (origin, title, pane, focusTarget) => modelActions.openBuiltinPane(origin, title, pane, focusTarget),
  );
  modelButton.append(icon(doc, "models"), teamMode.indicator, teamMode.badge, modelLabel, icon(doc, "chevron-down"));
  modelButton.dataset.action = "model-options";
  modelButton.popoverTargetElement = modelMenu;

  const configureModelBtn = doc.createElement("button");
  configureModelBtn.type = "button";
  configureModelBtn.className = "rsi-btn-ghost rsi-model-configure";
  const modelActions = createModelMenu({
    menu: modelMenu,
    trigger: modelButton,
    picker: searchableModelPicker,
    status: modelStatus,
    configureButton: configureModelBtn,
    teamCell: teamMode.element,
    labelSlot: labelSlot && { slots, handle: labelSlot },
    optionsSlot: composition.handles["conversation.input.model.options"],
    panesSlot: composition.handles["conversation.input.model.pane"],
    reportFailure: message => controller.store.setState(s => ({...s, lastError:message})),
    chooseEffort: applyComposerModelChange,
  });
  let captionSlot: SlotOutletController | undefined;
  let captionRoute: ModelRefWire | undefined;
  let captionText = "";

  function showModelLabel(text: string, selected?: ModelRefWire | null) {
    if (captionSlot && captionRoute === selected && captionText === text) return;
    captionSlot?.dispose();
    captionRoute = selected ?? undefined;
    captionText = text;
    captionSlot = selected && labelSlot && slots.activeSessionId
      ? mountModelLabel(labelSlot, modelCaption, selected, "trigger", true, text) : undefined;
    if (!captionSlot) {
      modelCaption.hidden = false;
      modelCaption.textContent = text;
    }
  }

  let composerModelSeq = 0;
  function applyComposerModelChange(model: ModelRefWire, effort: string | null) {
    const seq = ++composerModelSeq;
    const activeSessionId = controller.store.getSnapshot().activeSessionId;
    const syncDefault = async () => {
      const setup = controller.setup.store.getSnapshot();
      if (!setup.allowed) return;
      if (
        setup.defaultModel?.deployment === model.deployment &&
        setup.defaultModel.model === model.model &&
        setup.defaultReasoningEffort === effort
      ) {
        return;
      }
      const ok = await controller.setup.setDefaultConversationModel(model, effort);
      if (!ok && seq === composerModelSeq && controller.setup.store.getSnapshot().lastDiagnostic) {
        controller.store.setState(s => ({
          ...s,
          lastError: controller.setup.store.getSnapshot().lastDiagnostic,
        }));
      }
    };
    if (!activeSessionId) {
      void syncDefault();
      return;
    }
    void controller.selectSessionModel({ model, reasoning_effort: effort }).then(ok => {
      if (ok && seq === composerModelSeq) {
        void syncDefault();
      }
    });
  }

  const inputQueue = createInputQueue(doc, controller.mux, slots, () => promptInput.focus(), (target, text) => {
    const draft = controller.rescueQueueDraft(target, text);
    if (draft !== undefined) setDraft(draft);
  });
  const todoDock = createTodoDock(doc, () => promptInput.focus());
  const goalBar = createGoalBar(doc, controller.mux, slots, () => promptInput.focus());
  const inputDock = doc.createElement("div");
  const showInputDock = slotList<string>(inputDock, slots, "conversation.input.dock",
    (item, host) => slots.mountContribution(item, host, `input-dock:${item.pluginId}:${item.id}`), {tag:"div"});
  const composerPluginOutlet = doc.createElement("div");
  composerPluginOutlet.className = "rsi-composer-group";
  const showComposerSlots = slotList<string | null>(composerPluginOutlet, slots, "conversation.composer.toolbar",
    (item, host) => slots.mountContribution(item, host, `composer:${item.pluginId}:${item.id}`));
  const footerOutlet = doc.createElement("div");
  const showFooterSlots = slotList<boolean>(footerOutlet, slots, "sidebar.footer.action",
    (item, host, wide) => slots.mountContribution(item, host, `footer:${item.pluginId}:${item.id}`, {wide}, "root"));
  const expandedSidebar = {wide:true};
  const railSidebar = {wide:false};
  const onboarding = settingsOnboarding(shell, slots, openSettings, () => settingsDialog.close());
  const settingsSlot = createSettingsLauncher(doc, composition.handles, openSettings, onboarding.request, focusMain);
  const pluginTabs = new Map<string, RegisteredSlotContribution>();
  const readPluginTabs = () => {
    pluginTabs.clear();
    for (const item of slots.contributionsFor("sidebar.right.tab")) {
      const key = pluginDockKey(item.pluginId, item.id);
      if (!pluginTabs.has(key)) pluginTabs.set(key, item);
    }
  };
  const permissionPresets = createPermissionPresets(doc, (command, mode, revision) =>
    controller.executeSessionCommand(command, mode, revision),
    updateComposer);

  const permissionHost = doc.createElement("div");
  const modelHost = doc.createElement("div");
  leftComposerActions.append(
    addButton,
    permissionHost,
    controls("conversation.input.left", promptInput),
    composerPluginOutlet,
  );

  const rightComposerActions = doc.createElement("div");
  rightComposerActions.className = "rsi-composer-group";

  const stopBtn = doc.createElement("button");
  stopBtn.type = "button";
  stopBtn.className = "rsi-btn rsi-btn-danger";
  stopBtn.dataset.action = "stop-turn";
  stopBtn.hidden = true;
  stopBtn.addEventListener("click", () => {
    void controller.cancelActiveTurn();
  });

  const sendBtn = doc.createElement("button");
  sendBtn.type = "button";
  sendBtn.className = "rsi-composer-icon rsi-send";
  sendBtn.append(icon(doc, "arrow-up"));
  sendBtn.dataset.action = "send-prompt";

  const alternateSend = doc.createElement("button");
  alternateSend.type = "button";
  alternateSend.className = "rsi-btn";
  alternateSend.dataset.action = "alternate-send";
  alternateSend.hidden = true;

  const conversationBody = doc.createElement("div");
  conversationBody.className = "rsi-conversation-body";
  const scrollBody = doc.createElement("div");
  scrollBody.className = "rsi-scroll-body";
  scrollBody.dataset.conversationScroll = "";
  scrollBody.tabIndex = -1;
  const toBottom = doc.createElement("button");
  toBottom.type = "button";
  toBottom.className = "rsi-to-bottom";
  toBottom.hidden = true;
  toBottom.dataset.action = "jump-to-latest";
  toBottom.append(icon(doc, "chevron-down"));
  toBottom.onclick = () => {
    scrollBody.scrollTop = scrollBody.scrollHeight;
    transcript.focus({preventScroll:true});
  };

  function attachmentThumbnail(file: PublishedFileRef, className: string) {
    const url = controller.draftImageUrl(file);
    if (!url) return;
    const button = imageThumbnail(doc, url, file.name, className);
    button.dataset.action = "open-lightbox";
    return button;
  }

  const imageLightbox = createImageLightbox(doc);
  shell.addEventListener("click", event => {
    const trigger = event.target instanceof Element
      ? event.target.closest<HTMLElement>('[data-action="open-lightbox"]')
      : null;
    const image = trigger?.querySelector("img");
    if (image) imageLightbox.open(image.src, image.alt);
  });

  let activeTelemetry: SessionMetrics | null = null;
  let panelDetails: SessionPanelDetails | undefined;
  let panelAbort: AbortController | undefined;
  let telemetryAbort: AbortController | undefined;
  let displayedChat: string | null = null;
  let lastDurableTurns: readonly AssembledTurn[] = [];
  const manualDisclosures = new Map<string, boolean | number>();
  let foldRevision = 0;

  const readingWidth = createReadingWidthController({
    doc,
    stage: conversationBody,
    scrollPort: scrollBody,
    onWidthChange(width, reading) {
      sessionPanel.resize(width, reading);
      turnOutline.update(lastDurableTurns, width, displayedChat !== null);
      scheduleActiveTurn();
    },
  });

  let realSideChat: ReturnType<typeof createSideChat> | undefined;
  let realSideChatPromise: Promise<ReturnType<typeof createSideChat> | undefined> | undefined;
  const ensureSideChat = () => {
    if (realSideChat) return Promise.resolve(realSideChat);
    return (realSideChatPromise ??= loadSideChatModule().then(mod => {
      if (workbenchDisposed) return undefined;
      return (realSideChat ??= mod.createSideChat(
        controller, slots, dock, composition.handles["sidebar.chat.conversation"], text => {
          quotePreview.addQuote(text);
          if (dock.store.getSnapshot().isCompactViewport) dock.toggleRight();
          promptInput.focus();
        }, attachmentThumbnail,
      ));
    }));
  };
  const sideChat = {
    open(...args: Parameters<ReturnType<typeof createSideChat>["open"]>) {
      if (realSideChat) {
        realSideChat.open(...args);
        return;
      }
      void ensureSideChat().then(cc => cc?.open(...args));
    },
    openSession(...args: Parameters<ReturnType<typeof createSideChat>["openSession"]>) {
      if (realSideChat) {
        realSideChat.openSession(...args);
        return;
      }
      void ensureSideChat().then(cc => cc?.openSession(...args));
    },
    close(id?: string) {
      if (realSideChat) {
        realSideChat.close(id);
        return;
      }
      if (!dock.store.getSnapshot().chatTabs.length) return;
      if (id) dock.closeChatTabs(item => item.id === id);
      else dock.closeChatTabs();
    },
    mountPane(host: HTMLElement, id: string): () => void {
      if (realSideChat) return realSideChat.mountPane(host, id);
      let cancelled = false;
      let disposeInner: (() => void) | undefined;
      void ensureSideChat().then(cc => {
        if (!cancelled && cc && host.isConnected) disposeInner = cc.mountPane(host, id);
      });
      return () => {
        cancelled = true;
        disposeInner?.();
      };
    },
  };
  const sessionPanel = createSessionPanel({
    doc,
    slots,
    panelSlots: composition.handles,
    onSelectSubagent(agent) {
      openAgent({agent,root:controller.store.getSnapshot().activeSessionId!,tree:panelDetails!.subagents!.byParent});
    },
    onInspectSubagent(agent) {
      const parent = controller.store.getSnapshot().activeSessionId;
      if (parent) sideChat.open(parent, agent, agent.taskName || agent.sessionId,
        panelDetails?.subagents?.byParent);
    },
    onSelectFoldMode: mode => {
      controller.preferences.setDisplay("transcript_view", mode);
    },
    onEndInsetChange: readingWidth.setEndInset,
    onDetailsOpen() {
      if (activeTelemetry?.incomplete && !telemetryAbort) {
        void refreshActiveTelemetry(activeTelemetry.sessionId);
      }
    },
    onVisibilityChange(open) {
      syncJobList();
      if (open) void refreshPanelDetails();
      else panelAbort?.abort();
    },
    readTeamTasks: controller.readTeamTasks.bind(controller),
    readMcpSummary: signal => controller.readMcpSummary(signal),
  });

  const statistics = createUsageControls(doc, slots, sessionPanel.contextMeterPill);
  const transcriptArea = doc.createElement("div");
  transcriptArea.className = "rsi-transcript-area";
  const userTextRenderer = createUserText();
  const turnOutline = createTurnOutlineRail({
    doc,
    promptPrefix: userTextRenderer.prefix,
    stage: transcriptArea,
    onJumpToTurn(turn) {
      durableRows.scrollToKey(turn.anchorEntryId, "start") ?? durableRows.scrollToKey(`fold:${turn.turnKey}`, "start");
    },
  });

  let turnScrollRaf: number | null = null;
  const syncActiveTurnFromScroll = () => {
    if (!turnOutline.nav.offsetWidth) return;
    const row = durableRows.itemAtViewportOffset(24);
    if (row && "kind" in row) turnOutline.setActiveTurn(row.kind === "turn-tail" ? row.tail.turnNumber : row.turnNumber);
  };
  const scheduleActiveTurn = () => {
    if (turnOutline.nav.hidden || turnScrollRaf !== null) return;
    if (typeof requestAnimationFrame !== "function") {
      syncActiveTurnFromScroll();
      return;
    }
    turnScrollRaf = requestAnimationFrame(() => {
      turnScrollRaf = null;
      syncActiveTurnFromScroll();
    });
  };
  function updateScrollPosition() {
    const atEnd = displayedChat === null || nearListEnd(scrollBody);
    if (toBottom.hidden !== atEnd) toBottom.hidden = atEnd;
    scheduleActiveTurn();
    scheduleReading();
  }
  scrollBody.addEventListener("scroll", updateScrollPosition, {passive:true});

  const quotePreview = createQuotePreviewController({
    doc,
    stage: conversationBody,
    input: promptInput,
    transcript: scrollBody,
    quotes: controller.store.getSnapshot().draft.quotes,
    interaction(trigger) {
      const name = "conversation.chat.text-interaction";
      if (controller.store.getSnapshot().viewMode !== "chat") return;
      if (trigger === "contextmenu" && !slots.contributionsFor(name).some(item => item.key === trigger)) return;
      return composition.handles[name];
    },
    onQuotesChange: updateComposer,
  });

  // Give the gap its own hit area so touch adjustment cannot target the usage row.
  const composerSpace = doc.createElement("span");
  composerSpace.className = "rsi-composer-space";
  composerSpace.onclick = () => promptInput.focus({preventScroll:true});
  const standardActions = doc.createElement("div");
  standardActions.className = "rsi-composer-standard";
  standardActions.append(composerSpace, controls("conversation.input.right", promptInput), modelHost);
  const activityHost = doc.createElement("div");
  activityHost.className = "rsi-contributed-controls";
  rightComposerActions.append(standardActions, activityHost, stopBtn, sendBtn, alternateSend);
  composerControls.append(leftComposerActions, rightComposerActions);
  composerCard.addEventListener("click", event => {
    if (event.target === composerCard || event.target === composerControls) {
      promptInput.focus({preventScroll:true});
    }
  });

  let recalledSeq: number | undefined;
  let replacingPrompt = false;
  let submittingCommand: CommandClaim | undefined;
  let commandView: {outlet?:SlotOutletController} | undefined;
  function clearCommandView() {
    const outlet = commandView?.outlet;
    commandView = undefined;
    outlet?.dispose();
    outlet?.element.remove();
  }
  function executeSlash({id, name}: Pick<CommandClaim, "id" | "name">, revision: CommandClaim["revision"],
    argument: string | boolean = "", files?: readonly PublishedFileRef[]) {
    clearCommandView();
    const owner = composition.handles["conversation.chat.commandview"];
    const team = id === "rsi.team.mode" && typeof argument === "boolean";
    if (!owner || (!team && !slots.contributionsFor(owner.name).some(item => item.key === name))) {
      return controller.executeSessionCommand(id, argument, revision, files);
    }
    const pending = {};
    commandView = pending;
    return controller.executeSessionCommand(id, argument, revision, files, (target, outcome) => {
      if (commandView !== pending || slots.activeSessionId !== target || flowSource ||
        transcript.hidden || controller.store.getSnapshot().viewMode !== "chat") return;
      const host = doc.createElement("div");
      host.className = "rsi-interactions";
      interactionZone.before(host);
      const dismiss = () => {
        if (commandView !== pending) return;
        clearCommandView();
        promptInput.focus({preventScroll:true});
      };
      const outlet = owner.mountOutlet(host, {
        entryKey:name,
        fallback:team ? () => createTeamCommandRow(doc, argument, dismiss) : undefined,
        props:valid => ({
          node:{id, name, outcome},
          dismiss() { if (valid()) dismiss(); },
        }),
        onSelection(layer) { if (!layer && !team && commandView === pending) clearCommandView(); },
      });
      if (commandView === pending) commandView.outlet = outlet;
      else {
        outlet.dispose();
        host.remove();
      }
    });
  }
  let lastNonBlankDraft = false;
  let lastDraftLen = 0;
  function edited() {
    recalledSeq = undefined;
    const state = controller.store.getSnapshot();
    const text = promptInput.value;
    state.draft.text = text;
    const prevLen = lastDraftLen;
    lastDraftLen = text.length;
    if (
      lastNonBlankDraft &&
      text.length >= prevLen &&
      text.length > 0 &&
      !sendBtn.disabled &&
      attachmentsReady &&
      !state.draft.selectingPermission &&
      submittingCommand === undefined &&
      !suggestions.getCommandClaim()
    ) {
      return text;
    }
    updateComposer(state);
    lastNonBlankDraft = !sendBtn.disabled && text.length > 0 && /\S/.test(text);
    return text;
  }
  function attachFiles(files: Iterable<File>) {
    for (const file of files) void controller.attachFile(file);
  }
  const suggestions = createRichComposer({
    doc,
    input: promptInput,
    list: autocompleteBox,
    launcher: addButton,
    viewport: conversationBody,
    lookupFiles: (query, signal) => controller.completeFileReferenceItems(query, signal),
    getSessionDirectory: () => controller.store.getSnapshot(),
    lookupCommands: signal => controller.listSessionCommands(controller.store.getSnapshot().activeSessionId, signal),
    lookupSkills: signal => controller.listSessionSkills(controller.store.getSnapshot().activeSessionId, signal),
    getStagedReferences: () => controller.store.getSnapshot().draft.references.getSnapshot(),
    onCaptureSessionReference: (sessionId, title) => controller.captureSessionReference(sessionId, title),
    onRemoveStagedReference: ref => controller.removeStagedReference(ref),
    canOpenPicker(name) {
      const button = name === "model" ? modelButton : permissionPresets.button;
      return !standardActions.hidden && button.isConnected && !button.hidden && !button.disabled;
    },
    onExecuteBuiltinCommand: builtin => {
      if (takeover || customBar) return;
      if (builtin === "file") {
        const {draft} = controller.store.getSnapshot();
        const picker = doc.createElement("input");
        picker.type = "file";
        picker.multiple = true;
        picker.hidden = true;
        composerCard.append(picker);
        picker.oncancel = () => picker.remove();
        picker.onchange = () => {
          picker.remove();
          if (draft !== controller.store.getSnapshot().draft || !composerAddressable()) return;
          attachFiles(picker.files!);
        };
        picker.click();
      } else if (builtin === "model") {
        modelButton.click();
      } else if (builtin === "permission") {
        permissionPresets.button.click();
      } else if (builtin === "feedback") {
        openFeedback(root,controller,promptInput);
      } else if (builtin === "compact") {
        void controller.compactActiveSession();
      } else if (builtin === "clear") {
        startSession();
      }
    },
    onExecuteBareCommand: (cmd, rev) => {
      if (cmd.id === "rsi.goal.command" && rev) goalBar.openEditor(rev);
      else void executeSlash(cmd, rev);
    },
    onEdited: edited,
  });

  let guidance = "";
  const hint = doc.createElement("span");
  function renderHint() {
    const text = guidance === "session" ? hint.textContent.trim() : "";
    const placeholder = text || (guidance && t(guidance === "session" ? "composer.placeholder" : guidance));
    if (promptInput.placeholder !== placeholder) promptInput.placeholder = placeholder;
    const description = text || null;
    if (promptInput.ariaDescription !== description) promptInput.ariaDescription = description;
  }
  const hints = composition.handles["conversation.input.placeholder"]?.mountOutlet(hint, {
    visible:false,
    props:() => ({sessionId:slots.activeSessionId}),
    onSelection:renderHint,
  });
  function syncHint(state: WorkbenchModelState, blocked: boolean, text = state.draft.text) {
    let next = "";
    if (!blocked && compositionTarget !== promptInput) {
      if (!state.activeSessionId) next = state.activeWorkspaceId ? "composer.blank" : "composer.chooseWorkspace";
      else next = state.connected && !text && state.activeSessionId === slots.activeSessionId
        ? observations?.plan.getSnapshot() ? "composer.planPrompt" : "session" : "composer.placeholder";
    }
    if (next === guidance) return;
    const changeOutlet = next === "session" || guidance === "session";
    guidance = next;
    if (hints && changeOutlet) hints.show(next === "session");
    else renderHint();
  }
  function refreshHint(state = controller.store.getSnapshot()) {
    // Firefox can deliver compositionend before input copies the committed text to the draft.
    syncHint(state, Boolean(state.draft.media.getSnapshot().files.length || suggestions.getCommandClaim()), promptInput.value);
  }
  let attachmentsReady = controller.store.getSnapshot().draft.media.getSnapshot().files.every(isPublished);
  function updateComposer(state = controller.store.getSnapshot()) {
    const {files} = state.draft.media.getSnapshot();
    const refs = state.draft.references.getSnapshot();
    const hasQuotes = state.draft.quotes.length > 0;
    const claim = suggestions.getCommandClaim();
    syncHint(state, Boolean(files.length || claim));
    const disabled = state.draft.selectingPermission || !attachmentsReady
      || submittingCommand !== undefined && submittingCommand === claim
      || !referencesReady(refs)
      || (!files.length && !refs.length && !hasQuotes && !claim && !/\S/.test(state.draft.text));
    if (sendBtn.disabled !== disabled) sendBtn.disabled = disabled;
    if (disabled || !state.draft.text) lastNonBlankDraft = false;
    const hidden = !state.activeSessionRunning || disabled;
    if (alternateSend.hidden !== hidden) alternateSend.hidden = hidden;
  }

  const planStrip = doc.createElement("div");
  planStrip.className = "rsi-plan-mode";
  const planLabel = doc.createElement("span");
  const leavePlan = doc.createElement("button");
  leavePlan.type = "button";
  leavePlan.className = "rsi-plan-chip";
  const planButtonLabel = doc.createTextNode("");
  leavePlan.append(icon(doc, "edit-sm"), planButtonLabel);
  planStrip.append(planLabel, leavePlan);
  const planOutlet = doc.createElement("div");
  composerControls.insertBefore(planOutlet, rightComposerActions);
  const planSlot = composition.handles["conversation.input.plan"]?.mountOutlet(planOutlet, {fallback:planStrip});
  if (planSlot) planSlot.show(false);
  else { planOutlet.append(planStrip); planOutlet.hidden = true; }
  const attachments = createAttachmentRow(controller, promptInput, composition.handles["conversation.input.attachments"],
    attachmentThumbnail, attachFiles);
  for (const row of [attachments.strip, quotePreview.quoteStrip, suggestions.tokenBar]) {
    row.addEventListener("wheel", event => {
      if (!event.deltaY || event.deltaX || event.ctrlKey || row.scrollWidth <= row.clientWidth) return;
      const scale = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16
        : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? row.clientWidth : 1;
      const previous = row.scrollLeft;
      row.scrollLeft += Math.sign(event.deltaY) * Math.min(60, Math.abs(event.deltaY) * scale);
      if (row.scrollLeft !== previous) event.preventDefault();
    }, {passive:false});
  }
  composerCard.append(
    controls("conversation.input.overlay", promptInput),
    quotePreview.quoteStrip,
    suggestions.tokenBar,
    attachments.element,
    autocompleteBox,
    promptInput,
    composerControls,
  );
  let draftReview: HTMLButtonElement | undefined;
  function updateDraftReview() {
    const review = controller.inactiveDraftReview();
    if (!review) {
      draftReview?.remove();
      draftReview = undefined;
      return;
    }
    if (!draftReview) {
      draftReview = doc.createElement("button");
      draftReview.type = "button";
      draftReview.className = "rsi-btn-ghost rsi-draft-review";
      composerCard.prepend(draftReview);
    }
    draftReview.textContent = t("composer.inactiveDrafts", {count:review.count});
    draftReview.onclick = () => { void review.open(); promptInput.focus(); };
  }
  updateDraftReview();
  const sharedReading = doc.createElement("section");
  const sessionReading = doc.createElement("section");
  sharedReading.hidden = sessionReading.hidden = true;
  const composerSeat = doc.createElement("div");
  composerSeat.className = "rsi-composer-seat";
  scrollBody.append(sharedReading, sessionReading, transcript, composerSeat);
  transcriptArea.append(sessionPanel.panel, toBottom);
  conversationBody.append(scrollBody, transcriptArea, readingWidth.leftHandle, readingWidth.rightHandle);
  let composerHeight = 0, viewportHeight = 0;
  const seatSize = new doc.defaultView!.ResizeObserver(entries => {
    const before = viewportHeight - composerHeight;
    for (const entry of entries) {
      const height = entry.borderBoxSize[0]!.blockSize;
      if (entry.target === composerSeat) composerHeight = height;
      else viewportHeight = height;
    }
    const room = viewportHeight - composerHeight;
    const following = displayedChat !== null && nearListEnd(scrollBody, before - room);
    const pinned = room >= 44;
    composerSeat.classList.toggle("is-inline", !pinned);
    const inset = pinned ? composerHeight + "px" : "0px";
    transcriptArea.style.bottom = inset;
    scrollBody.style.scrollPaddingBottom = inset;
    if (following) scrollBody.scrollTop = scrollBody.scrollHeight;
  });
  seatSize.observe(scrollBody, {box:"border-box"});
  seatSize.observe(composerSeat, {box:"border-box"});
  function syncStatistics() {
    if (composerCard.hidden) {
      statistics.dock.hidden = true;
      return;
    }
    const state = controller.store.getSnapshot();
    const session = !transcript.hidden && trajectory && !isBlank(state) ? state.activeSessionId : displayedChat;
    statistics.update(session, activeTelemetry,
      controller.preferences.displayStore.getSnapshot().performance_usage);
  }
  const frame = doc.createElement("div");
  frame.append(conversationBody);
  const heroFrame = composition.handles["conversation.hero.frame"]?.mountOutlet(frame, {
    children:conversationBody, props:{hero:false},
  });
  let frameHero = false;
  mainArea.append(replacement, topbar, errorBanner, trajectoryTools, heroFrame ? frame : conversationBody);

  function sessionCwd(state: WorkbenchModelState) {
    return state.activeSummary?.cwd || state.activeWorkspace?.path;
  }
  function syncStagePanels() {
    const state = controller.store.getSnapshot();
    const waitingForInput = Boolean(state.approvals.length || state.questions.length);
    sessionPanel.update({
      sessionId: transcript.hidden ? null : state.activeSessionId,
      viewMode: state.viewMode,
      cwd: sessionCwd(state),
      extraPaths: state.workspaces.find(ws => ws.id === state.activeWorkspaceId)?.extraPaths,
      location: state.activeWorkspace?.location,
      workspacePluginCount: state.mountedWorkspacePlugins.length,
      activeSessionRunning: state.activeSessionRunning && !waitingForInput,
      waitingForInput,
      foldMode: controller.preferences.displayStore.getSnapshot().transcript_view,
      telemetry: activeTelemetry,
      details: panelDetails,
    });
  }

  async function refreshPanelDetails() {
    const {activeSessionId: sid, historyLoaded} = controller.store.getSnapshot();
    if (!sid || !historyLoaded) return;
    panelAbort?.abort();
    const abort = panelAbort = new AbortController();
    const details = await controller.readSessionPanelDetails(sid, abort.signal);
    if (abort.signal.aborted) return;
    panelAbort = undefined;
    panelDetails = details;
    syncStagePanels();
  }

  async function refreshActiveTelemetry(sid: string) {
    telemetryAbort?.abort();
    const abort = telemetryAbort = new AbortController();
    const metrics = await controller.readSessionMetrics(sid, abort.signal, sessionPanel.detailsVisible);
    if (abort.signal.aborted) return;
    telemetryAbort = undefined;
    activeTelemetry = metrics;
    syncStatistics();
    syncStagePanels();
  }

  let realSessionSurfaces: ReturnType<typeof createSessionSurfacesCoordinator> | undefined;
  let creatingSessionSurfaces = false;
  const ensureSessionSurfaces = () => {
    if (realSessionSurfaces) return realSessionSurfaces;
    if (sessionSurfacesModCache) {
      realSessionSurfaces = sessionSurfacesModCache.createSessionSurfacesCoordinator({
        doc,
        win: options?.sandboxWin,
        stripRoot: surfaceStrip,
        controller,
        slots,
        dock,
        bridge,
        sandboxPool: options?.sandboxPool,
        sandboxInitTimeoutMs: options?.sandboxInitTimeoutMs,
      });
      return realSessionSurfaces;
    }
    if (!creatingSessionSurfaces) {
      creatingSessionSurfaces = true;
      void loadSessionSurfacesModule().then(() => {
        creatingSessionSurfaces = false;
        if (workbenchDisposed) return;
        ensureSessionSurfaces()?.sync();
      });
    }
    return undefined;
  };
  const sessionSurfacesView = {
    sync() {
      const snap = controller.store.getSnapshot();
      if (!realSessionSurfaces && !options?.sandboxPool && !snap.liveSurfaces.length && !snap.mountedWorkspacePlugins.length) {
        return;
      }
      ensureSessionSurfaces()?.sync();
    },
    dispose() {
      realSessionSurfaces?.dispose();
    },
  };

  const setDraft = (value: string) => {
    suggestions.close();
    promptInput.value = value;
    suggestions.syncTokens(edited());
  };
  const appendMentionPaths = (paths: readonly string[]) => {
    const {activeWorkspace} = controller.store.getSnapshot();
    const cwd = activeWorkspace?.location.kind === "local" ? activeWorkspace.path : undefined;
    const mentions:string[] = [];
    for (const raw of paths) {
      const mention = formatMention(mentionPath(raw,cwd));
      if (mention) mentions.push(mention);
    }
    if (mentions.length < paths.length) {
      controller.store.setState(s => ({...s, lastError:t("composer.unrepresentablePath")}));
    }
    if (!mentions.length) return;
    const cur = promptInput.value;
    const prefix = cur && !/\s$/.test(cur) ? " " : "";
    promptInput.value = `${cur}${prefix}${mentions.join(" ")} `;
    promptInput.dispatchEvent(new Event("input", { bubbles: true }));
    promptInput.focus();
  };

  const composerAddressable = () =>
    !takeover && !customBar && composerCard.isConnected &&
    panelArea.hidden &&
    drawerScrim.hidden && !root.querySelector('dialog[open], [aria-modal="true"]:not([hidden])');

  const fileDrop = installFileDrop(shell, composerAddressable, attachFiles,
    () => controller.store.setState(s => ({...s, lastError:t("composer.dropFolder")})));
  let composerDragDepth = 0;
  const setComposerDropActive = (active: boolean) => {
    if (active) composerCard.dataset.dropActive = "true";
    else delete composerCard.dataset.dropActive;
  };
  const resetComposerDrop = () => {
    fileDrop.reset();
    composerDragDepth = 0;
    setComposerDropActive(false);
  };
  composerCard.addEventListener("dragenter", event => {
    if (!event.dataTransfer || !fileTransfers.canDrop(event.dataTransfer) || !composerAddressable()) return;
    event.preventDefault();
    composerDragDepth += 1;
    setComposerDropActive(true);
  });
  composerCard.addEventListener("dragover", event => {
    if (!event.dataTransfer || !fileTransfers.canDrop(event.dataTransfer) || !composerAddressable()) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "copy";
  });
  composerCard.addEventListener("dragleave", () => {
    composerDragDepth = Math.max(0, composerDragDepth - 1);
    if (composerDragDepth === 0) setComposerDropActive(false);
  });
  composerCard.addEventListener("drop", event => {
    resetComposerDrop();
    const transfer = event.dataTransfer;
    if (!transfer || !composerAddressable()) return;
    const activeSid = controller.store.getSnapshot().activeSessionId;
    const item = fileTransfers.acceptDrop(activeSid, transfer);
    if (item) {
      event.preventDefault();
      if (typeof item === "string") appendMentionPaths([item]);
      else {
        suggestions.close();
        void controller.captureSessionReference(item.sourceSessionId,item.label);
        promptInput.focus();
      }
    }
  });
  const unsubNativeFileDrop = typeof bridge.onNativeFileDrop === "function"
    ? bridge.onNativeFileDrop(detail => {
      if (!composerAddressable()) {
        setComposerDropActive(false);
        return;
      }
      if (detail.phase === "enter" || detail.phase === "over") {
        setComposerDropActive(true);
        return;
      }
      setComposerDropActive(false);
      if (detail.phase === "drop" && detail.entries.length > 0) {
        appendMentionPaths(detail.entries.map(entry => entry.path));
      }
    })
    : () => {};
  promptInput.addEventListener("paste", event => {
    if (!composerAddressable()) return;
    const data = event.clipboardData;
    if (data?.files.length) {
      event.preventDefault();
      attachFiles(data.files);
      return;
    }
    if (!bridge.isDesktop || data?.getData("text/plain")) return;
    event.preventDefault();
    const {draft} = controller.store.getSnapshot();
    void bridge.readClipboardImage().then(img => {
      if (!img || draft !== controller.store.getSnapshot().draft || !composerAddressable()) return;
      void controller.attachFile(new File([img.bytes], "clipboard.png", {type: img.mediaType}));
    }).catch(() => {});
  });
  promptInput.addEventListener("input", event => {
    const text = edited();
    const {inputType, isComposing, data} = event as InputEvent;
    if (isComposing || (inputType === "insertCompositionText" && data === "")) return;
    if (replacingPrompt || inputType === "historyUndo" || inputType === "historyRedo") {
      suggestions.close();
      suggestions.syncTokens(text);
    } else if (!suggestions.isActive() && !text.includes("@") && !text.includes("/") && !text.includes("$")) {
      suggestions.syncTokens(text);
    } else {
      void suggestions.refresh(text);
    }
  });
  promptInput.addEventListener("compositionend", event => {
    if (event.data && doc.activeElement === promptInput) void suggestions.refresh();
  });
  function recallPrompt(older: boolean): boolean {
    const {activeSessionId, draft, entries} = controller.store.getSnapshot();
    const value = promptInput.value;
    if (!activeSessionId || draft.submitting || promptInput.selectionStart !== value.length ||
        promptInput.selectionEnd !== value.length || (recalledSeq === undefined && (value !== "" || !older))) return false;
    const start = recalledSeq === undefined ? entries.length : entries.findLastIndex(row => row.factSeq === recalledSeq);
    if (start < 0) return false;
    const current = entries.at(start);
    const currentText = current?.promptText ?? current?.text;
    const step = older ? -1 : 1;
    let text = "";
    let seq: number | undefined;
    for (let i = start + step; i >= 0 && i < entries.length; i += step) {
      const row = entries.at(i)!;
      if (row.role !== "user" || row.factSeq === undefined) continue;
      const prompt = row.promptText ?? row.text;
      if (prompt === currentText || !/\S/.test(prompt)) continue;
      text = prompt;
      seq = row.factSeq;
      break;
    }
    if (older && seq === undefined) return false;
    // Browser editing commands preserve the textarea's native undo stack.
    promptInput.select();
    replacingPrompt = true;
    try {
      if (!doc.execCommand(text ? "insertText" : "delete", false, text)) {
        promptInput.setSelectionRange(value.length, value.length);
        return false;
      }
      recalledSeq = seq;
      return true;
    } finally {
      replacingPrompt = false;
    }
  }
  function submitPrompt(alternate: boolean) {
    if (sendBtn.disabled || takeover || customBar) return;
    const claim = suggestions.getCommandClaim();
    const state = controller.store.getSnapshot();
    if (claim) {
      const { files } = state.draft.media.getSnapshot();
      if (!files.every(isPublished)) return;
      if (!claim.acceptsAttachments && files.length > 0) {
        controller.store.setState(s => ({
          ...s,
          lastError: t("composer.commandNoAttachments", { name: claim.name }),
        }));
        return;
      }
      const text = promptInput.value;
      submittingCommand = claim;
      updateComposer();
      void executeSlash(claim, claim.revision, text.trim(), files).then(accepted => {
        if (submittingCommand === claim) submittingCommand = undefined;
        if (accepted) {
          if (suggestions.getCommandClaim() === claim) {
            suggestions.clearCommandClaim();
            if (promptInput.value === text) setDraft("");
          }
        }
        updateComposer();
      });
      return;
    }
    if (promptInput.value.trim() === "/feedback") {
      if (state.activeSessionId) {
        setDraft("");
        openFeedback(root,controller,promptInput);
      } else controller.store.setState(s=>({...s,lastError:t("feedback.selectSession")}));
      return;
    }
    if (!state.activeSessionId && !state.activeWorkspaceId) {
      chooseDraftDirectory();
      return;
    }
    clearCommandView();
    const rawText = promptInput.value;
    setDraft("");
    const delivery = submitDelivery(controller.preferences.store.getSnapshot().web,
      state.activeSessionRunning, alternate);
    const pending = controller.submitPrompt(rawText, delivery);
    quotePreview.showQuotes(state.draft.quotes);
    void pending.then(({restoreText}) => {
      if (restoreText === undefined || controller.store.getSnapshot().draft !== state.draft) return;
      quotePreview.showQuotes(state.draft.quotes);
      if (!promptInput.value) setDraft(restoreText);
    });
  }
  sendBtn.onclick = () => submitPrompt(false);
  alternateSend.onclick = () => submitPrompt(true);

  const markdownPrefixScratch = doc.createElement("div");
  let previousTranscriptMode: "chat" | "trajectory" | undefined;
  let previousTranscriptLocale: LocaleCode | undefined;
  const emptyPlaceholderEl = doc.createElement("div");
  emptyPlaceholderEl.className = "rsi-empty-state";
  const emptyHeading = doc.createElement("h2");
  const logo = (width: number, height: number) => {
    const image = doc.createElement("img");
    image.src = "/logo.svg";
    image.alt = "";
    image.width = width;
    image.height = height;
    return image;
  };
  const heroMark = singleRootSlot(composition.handles, "conversation.hero.brand.mark", doc.createElement("span"), logo(34, 25), {size:34});
  const sidebarMark = singleRootSlot(composition.handles, "sidebar.brand.mark", doc.createElement("span"), logo(24, 24), {size:24});
  const sidebarName = singleRootSlot(composition.handles, "sidebar.brand.name", doc.createElement("strong"), doc.createTextNode(t("app.title")));
  const heroTitle = doc.createElement("span");
  const headline = doc.createElement("span");
  const headingText = doc.createElement("span");
  headline.append(headingText);
  let headlineLayers: SlotOutletController | undefined;
  function showChoices(visible: boolean) {
    switcher.sync(visible);
    preset.sync(visible);
    showHeroOptions(visible ? slots.activeSessionId ?? undefined : undefined);
  }
  function showHome() {
    const visible = !mainArea.hidden && !transcript.hidden && !!emptyPlaceholderEl.parentElement;
    if (visible !== frameHero) {
      frameHero = visible;
      onboarding.showHome(visible && controller.store.getSnapshot().connected);
      mainArea.classList.toggle("rsi-new-conversation", visible);
      heroFrame?.update({props:{hero:visible}});
    }
    showChoices(visible);
    heroMark.show(visible);
    if (visible) {
      headlineLayers ??= composition.handles["conversation.hero.headline"]?.mountOutlet(headline, {children: headingText});
    } else if (headlineLayers) {
      headlineLayers.dispose();
      headlineLayers = undefined;
      headline.append(headingText);
      headline.hidden = false;
    }
  }
  const previewLabel = doc.createElement("small");
  heroTitle.append(headline, previewLabel);
  emptyHeading.append(heroMark.element, heroTitle);
  const {run:archive, runWorkspace:archiveWorkspace, dismissNotice} = createArchiveAction(shell, controller, slots, composition);
  const localLauncher = createLocalLauncher(root, controller.mux);
  function openInCommands(path: string, dismiss?: () => void) {
    const {apps, busy} = localLauncher.state.getSnapshot();
    return apps.map(app => ({
      id: `open-in:${app.id}`, label: app.label, disabled: busy,
      onSelect: () => {
        dismiss?.();
        void localLauncher.launch(path, app, true).then(notice => {
          if (notice) controller.store.setState(s => ({...s, lastError:t(notice)}));
        });
      },
    }));
  }
  const workspaceBrowser = createWorkspaceBrowser(doc, controller, navigateToConversation, archive,
    () => Boolean(panelArea.hidden), slots, composition.handles,
    id => { void import("./rename-session.ts").then(m => m.openRenameSession(shell, controller, id, isCompositionKey)); },
    {
      openIn: path => {
        const children = openInCommands(path);
        if (children.length) return {id:"open-in", label:t("openIn.menu"), children};
      },
      editWorkspace: ws => {
        void import("./workspace-dialogs.ts").then(m => m.openEditWorkspace(shell, controller, ws, isCompositionKey,
          pickFolder => openWorkspacePicker(shell, controller, {location: ws.location, pickFolder}, bridge, slots,
            composition.handles["workspace.picker.directoryFlow"], t("workspace.addFolder"))));
      },
      deleteWorkspace: (ws, displayTitle) => { void import("./workspace-dialogs.ts").then(m => m.openDeleteWorkspace(shell, controller, ws, displayTitle)); },
      archiveWorkspace,
      canRevealWorkspace: async ws => {
        if (ws.location.kind !== "local") return false;
        await localLauncher.load();
        return localLauncher.state.getSnapshot().apps.some(app => app.category === "file_manager");
      },
      revealWorkspace: async ws => {
        const errorKey = await localLauncher.launch(ws.path);
        if (errorKey) controller.store.setState(s => ({ ...s, lastError: t(errorKey) }));
      },
    },
    () => toolbar?.localize());
  const REORDER_MIME = "application/x-rsi-session-reorder";
  workspaceBrowser.root.addEventListener("dragstart",event=>{
    const row = event.target instanceof HTMLElement && event.target.closest<HTMLButtonElement>(".rsi-session-item[draggable=true]");
    if (!row) return;
    const {activeSessionId,sessions} = controller.store.getSnapshot();
    const item = sessions.find(session=>session.sessionId === row.dataset.sessionId);
    if (!event.dataTransfer || !item || item.draftKind) {
      event.preventDefault();
      return;
    }
    if (item.sessionId !== activeSessionId) {
      fileTransfers.beginDrag(row,event.dataTransfer,{sourceSessionId:item.sessionId,label:item.title ?? item.sessionId});
    }
    if (item.workspaceId && !item.archived) {
      event.dataTransfer.setData(REORDER_MIME,JSON.stringify({workspaceId:item.workspaceId,sessionId:item.sessionId}));
    } else if (item.sessionId === activeSessionId) event.preventDefault();
  });
  workspaceBrowser.root.addEventListener("dragover", event => {
    if (!event.dataTransfer?.types?.includes(REORDER_MIME)) return;
    const target = event.target instanceof HTMLElement && event.target.closest<HTMLButtonElement>(".rsi-session-item[data-session-id]");
    if (!target) return;
    event.preventDefault();
  });
  workspaceBrowser.root.addEventListener("drop", event => {
    const raw = event.dataTransfer?.getData(REORDER_MIME);
    if (!raw) return;
    const target = event.target instanceof HTMLElement ? event.target.closest<HTMLButtonElement>(".rsi-session-item[data-session-id]") : null;
    if (!target?.dataset.sessionId) return;
    let payload: { workspaceId?: string; sessionId?: string };
    try { payload = JSON.parse(raw); } catch { return; }
    if (!payload.workspaceId || !payload.sessionId || payload.sessionId === target.dataset.sessionId) return;
    const dest = controller.store.getSnapshot().sessions.find(s => s.sessionId === target.dataset.sessionId);
    if (!dest || dest.workspaceId !== payload.workspaceId || dest.draftKind || dest.archived) return;
    event.preventDefault();
    void controller.reorderSessionInWorkspace(payload.workspaceId, payload.sessionId, dest.sessionId);
  });
  workspaceBrowser.root.addEventListener("keydown", event => {
    if (!event.altKey || (event.key !== "ArrowUp" && event.key !== "ArrowDown")) return;
    if (workspaceBrowser.getGroupBy() !== "workspace") return;
    const row = event.target instanceof HTMLElement ? event.target.closest<HTMLButtonElement>(".rsi-session-item[data-session-id]") : null;
    if (!row?.dataset.sessionId) return;
    const { sessions } = controller.store.getSnapshot();
    const current = sessions.find(s => s.sessionId === row.dataset.sessionId);
    if (!current?.workspaceId || current.draftKind || current.archived) return;
    const peers = sessions.filter(s => s.workspaceId === current.workspaceId && !s.draftKind && !s.archived);
    const idx = peers.findIndex(s => s.sessionId === current.sessionId);
    if (idx < 0) return;
    if (event.key === "ArrowUp" && idx > 0) {
      event.preventDefault();
      void controller.reorderSessionInWorkspace(current.workspaceId, current.sessionId, peers[idx - 1]!.sessionId);
    } else if (event.key === "ArrowDown" && idx + 1 < peers.length) {
      event.preventDefault();
      const before = idx + 2 < peers.length ? peers[idx + 2]!.sessionId : null;
      void controller.reorderSessionInWorkspace(current.workspaceId, current.sessionId, before);
    }
  });
  let workbenchDisposed = false;
  function openWorkspacePickerSync(
    hostRoot: HTMLElement,
    conversation: Parameters<typeof openWorkspacePicker>[2],
    owner: Parameters<typeof openWorkspacePicker>[5],
    titleText?: string,
    onClose?: () => void,
  ) {
    if (workbenchDisposed) {
      onClose?.();
      return;
    }
    const dialog = openWorkspacePicker(hostRoot, controller, conversation, bridge, slots, owner, titleText);
    if (onClose) dialog.addEventListener("close", onClose, { capture: true, once: true });
  }
  function chooseDraftDirectory() {
    openWorkspacePickerSync(shell, "blank", composition.handles["conversation.hero.workspace.directoryFlow"]);
  }
  const switcher = workspaceSwitcher(doc, controller, slots, composition.handles["conversation.hero.workspace"],
    workspaceBrowser.labels, chooseDraftDirectory);
  const preset = agentPresetPicker(doc, controller, composerCard, promptInput, composition.handles["conversation.hero.agentPreset"]);
  permissionHost.after(preset.composer);
  const heroOptions = doc.createElement("div");
  const showHeroOptions = slotList<string>(heroOptions, slots, "conversation.hero.options",
    (item, host) => slots.mountContribution(item, host, `hero-option:${item.pluginId}:${item.id}`),
    {tag:"div", focusOnRemoval:() => switcher.button.focus()});
  const blankChoices = doc.createElement("div");
  blankChoices.className = "rsi-blank-choices";
  blankChoices.append(switcher.button, switcher.menu, preset.element, heroOptions);
  emptyPlaceholderEl.append(emptyHeading, blankChoices);

  let compositionEnded = false;
  const isCompositionKey = (event: KeyboardEvent) =>
    compositionTarget !== null || compositionEnded || event.isComposing || event.keyCode === 229;
  const toggleShortcuts = () => {
    void import("./keyboard-shortcuts.ts").then(m => m.toggleKeyboardShortcuts(shell, shortcuts, isCompositionKey));
  };
  const shortcutButton = doc.createElement("button");
  shortcutButton.id = "rsi-edit-shortcuts";
  shortcutButton.type = "button";
  shortcutButton.className = "rsi-btn";
  let removeGeneralSettings: (() => void) | undefined;
  let remoteSectionImpl: ReturnType<typeof import("./remote-settings.ts")["createRemoteSettingsSection"]> | undefined;
  function registerLazyRemoteSettings() {
    const unregister = slots.forGeneration("rsi.remote", "rsi.remote").register({
      slot: "settings.section",
      id: "remote-connection",
      order: 30,
      title: t("remote.title"),
      render(host, ctx) {
        if (!remoteSectionImpl && remoteSettingsModCache) {
          remoteSectionImpl = remoteSettingsModCache.createRemoteSettingsSection(composition.handles, controller.mux, bridge, shell);
        }
        if (remoteSectionImpl) return remoteSectionImpl.render(host, ctx);
        let active = true;
        let cleanup: (() => void) | undefined;
        void loadRemoteSettingsModule().then(({ createRemoteSettingsSection }) => {
          if (!active || workbenchDisposed) return;
          remoteSectionImpl ??= createRemoteSettingsSection(composition.handles, controller.mux, bridge, shell);
          cleanup = remoteSectionImpl.render(host, ctx);
        });
        return () => {
          active = false;
          cleanup?.();
        };
      },
    });
    return () => {
      remoteSectionImpl?.dispose();
      remoteSectionImpl = undefined;
      unregister();
    };
  }
  let removeRemoteSettings = registerLazyRemoteSettings();
  function registerLazyPresetSettings() {
    let cleanupInner: (() => void) | undefined;
    const unregister = slots.forGeneration("rsi.agent-presets", "rsi.agent-presets").register({
      slot: "settings.section", id: "agent-presets", order: 20, title: t("preset.settings"),
      render(host) {
        if (presetSettingsModCache) {
          return presetSettingsModCache.mountPresetSettingsSection(host, controller.setup, controller.preferences.store);
        }
        let disposed = false;
        void loadPresetSettingsModule().then(mod => {
          if (disposed || workbenchDisposed || !host.isConnected) return;
          cleanupInner = mod.mountPresetSettingsSection(host, controller.setup, controller.preferences.store);
        });
        return () => {
          disposed = true;
          cleanupInner?.();
          cleanupInner = undefined;
        };
      },
    });
    return () => {
      cleanupInner?.();
      cleanupInner = undefined;
      unregister();
    };
  }
  let removePresetSettings: (() => void) | undefined;
  function syncPresetSettings() {
    removePresetSettings?.();
    removePresetSettings = controller.setup.store.getSnapshot().allowed
      ? registerLazyPresetSettings()
      : undefined;
  }
  syncPresetSettings();
  function focusMain() {
    if (panelArea.hidden) promptInput.focus();
    else panelArea.querySelector<HTMLElement>("h1")?.focus();
  }
  function restoreSettingsOpenerFocus() {
    const opener = typeof settingsOpener === "string"
      ? shell.querySelector<HTMLElement>(`[data-action="${settingsOpener}"]`) : settingsOpener;
    settingsOpener = "open-settings";
    if (opener?.checkVisibility()) opener.focus();
    else if (settingsSlot.more.isConnected) settingsSlot.more.focus();
    else focusMain();
  }
  const warmSettingsBundle = () => { void loadSettingsDialogBundle(); };
  settingsSlot.button.addEventListener("pointerenter", warmSettingsBundle, { once: true, passive: true });
  settingsSlot.button.addEventListener("focus", warmSettingsBundle, { once: true, passive: true });
  let resolvedSettingsDialog: SettingsDialogController | undefined;
  let settingsDialogClosed = false;
  let pendingSettingsSection: string | null | undefined;
  const settingsDialog: SettingsDialogController = {
    open(section?: string) {
      settingsDialogClosed = false;
      if (resolvedSettingsDialog) {
        resolvedSettingsDialog.open(section);
        return;
      }
      pendingSettingsSection = section ?? "";
      settingsSlot.button.setAttribute("aria-expanded", "true");
      void loadSettingsDialogBundle().then(([{ createSettingsDialogController }, { registerGeneralSettings }]) => {
        if (workbenchDisposed) return;
        if (!removeGeneralSettings) {
          removeGeneralSettings = registerGeneralSettings(
            slots,
            shortcutButton,
            toggleShortcuts,
            controller,
            localLauncher,
            bridge.isDesktop,
            () => browserFeatureEnabled,
          );
        }
        resolvedSettingsDialog ??= createSettingsDialogController(
          doc, shell, controller, slots, composition.handles, settingsSlot.button, restoreSettingsOpenerFocus,
        );
        if (!settingsDialogClosed && pendingSettingsSection !== undefined) {
          const target = pendingSettingsSection || undefined;
          pendingSettingsSection = undefined;
          resolvedSettingsDialog.open(target);
        }
      });
    },
    close() {
      settingsDialogClosed = true;
      const wasPending = pendingSettingsSection !== undefined;
      pendingSettingsSection = undefined;
      if (resolvedSettingsDialog) {
        resolvedSettingsDialog.close();
      } else if (wasPending) {
        settingsSlot.button.setAttribute("aria-expanded", "false");
        restoreSettingsOpenerFocus();
      }
    },
    handleKeyDown(event: KeyboardEvent) {
      if (resolvedSettingsDialog) {
        resolvedSettingsDialog.handleKeyDown(event);
      } else if (pendingSettingsSection !== undefined && event.key === "Escape") {
        event.preventDefault();
        settingsDialog.close();
      }
    },
    rerender(tab?: SettingsTabId) {
      resolvedSettingsDialog?.rerender(tab);
    },
  };
  const quota = createQuotaNotice(bottom.element, composition.handles["shell.quota-notice"], () => {
    settingsOpener = "open-settings";
    settingsDialog.open("models");
  }, focusMain);
  controller.onTurnFailure = code => {
    if (code === "provider.quota") quota.show(controller.setup.store.getSnapshot().allowed);
  };

  const pluginMenu = entryMenu(() => openPanel("plugins"), prompt => startDraftWith(prompt, true));
  const removeConversationMenu = registerConversationMenu(slots, pluginMenu);
  const removePluginSettingsLink = registerPluginSettingsLink(slots, () => {
    settingsDialog.close();
    openPanel("plugins");
    activePanel?.showInstalled?.();
  });

  modelButton.addEventListener("click", () => {
    if (!modelButton.isConnected || modelButton.popoverTargetElement) return;
    settingsOpener = "configure-models";
    settingsDialog.open("models");
  });
  configureModelBtn.addEventListener("click", () => {
    modelMenu.hidePopover();
    settingsOpener = "model-options";
    settingsDialog.open("models");
  });

  function showConversation(focus = false) {
    if (!activePanel) return;
    const {opener, dispose} = activePanel;
    dispose();
    activePanel = undefined;
    syncHeaderEdges(dock.store.getSnapshot());
    opener.removeAttribute("aria-current");
    panelArea.hidden = true;
    syncDocumentTitle();
    mainArea.hidden = false;
    syncReadingVisibility();
    panels.syncMarks();
    workspaceBrowser.updateSelection();
    renderRightDock();
    if (focus) (opener.checkVisibility() ? opener : panels.more.checkVisibility() ? panels.more : promptInput).focus();
  }
  function openPanel(kind: "plugins" | "schedules" | PluginPanel, task?: ScheduleLink) {
    actionCards.closePage();
    const opener = typeof kind === "string" ? panels[kind] : kind.opener;
    dock.closeCompactDrawers();
    clearHistorySearch();
    let pendingView: "installed" | "profile" | undefined;
    let disposed = false;
    let resolved: {dispose(): void; showInstalled?(): void; showProfile?(): void} | undefined;
    if (activePanel?.opener === opener) {
      const heading = panelArea.querySelector("h1");
      if (heading) heading.focus();
      return;
    }
    activePanel?.dispose();
    activePanel?.opener.removeAttribute("aria-current");
    mainArea.hidden = true;
    syncReadingVisibility();
    const panelKind = typeof kind === "string" ? kind : "contributed-panel";
    panelArea.className = "rsi-pane-main rsi-" + panelKind;
    panelArea.setAttribute("aria-labelledby", "rsi-" + panelKind + "-title");
    resetComposerDrop();
    panelArea.hidden = false;
    syncDocumentTitle();
    opener.setAttribute("aria-current", "page");
    panels.syncMarks();
    workspaceBrowser.updateSelection();
    renderRightDock();
    const close = () => showConversation(true);
    const toggle = leading?.element ?? null;
    const proxy = {
      opener,
      dispose() {
        disposed = true;
        resolved?.dispose();
      },
      showInstalled() {
        if (resolved) resolved.showInstalled?.();
        else pendingView = "installed";
      },
      showProfile() {
        if (resolved) resolved.showProfile?.();
        else pendingView = "profile";
      },
    };
    activePanel = proxy;
    if (typeof kind !== "string") {
      resolved = mountPluginPanel(slots, panelArea, toggle, kind, close);
    } else if (kind === "plugins") {
      void loadPluginWorkspaceModule().then(({ mountPluginWorkspace }) => {
        if (disposed || activePanel !== proxy) return;
        resolved = mountPluginWorkspace(panelArea, controller, toggle, close, slots, composition.handles);
        if (pendingView === "installed") resolved.showInstalled?.();
        else if (pendingView === "profile") resolved.showProfile?.();
      });
    } else {
      void loadScheduleWorkspaceModule().then(({ mountScheduleWorkspace }) => {
        if (disposed || activePanel !== proxy) return;
        resolved = mountScheduleWorkspace(panelArea, controller, slots, toggle, close, startDraftWith, id => {
          showConversation();
          void controller.selectSession(id);
          promptInput.focus();
        }, pick => openWorkspacePicker(panelArea, controller, pick, bridge, slots, composition.handles["workspace.picker.directoryFlow"],
          t("workspace.scheduleDirectory")),task);
      });
    }
  }
  function startDraftWith(prompt: string, creator = false) {
    navigateToConversation();
    const state = controller.store.getSnapshot();
    if (state.activeSessionId) controller.selectWorkspace(state.activeWorkspaceId, "blank");
    const draft = controller.store.getSnapshot().draft;
    if (creator) {
      draft.preset = {id:"creator", name:t("preset.creator.name"), source:"system"};
      preset.sync();
    }
    setDraft((draft.text ? draft.text + "\n\n" : "") + prompt);
    promptInput.focus();
  }
  function navigateToConversation() {
    showConversation();
    dock.closeCompactDrawers();
  }
  function startSession() {
    startSessionIn(controller.store.getSnapshot().activeWorkspaceId);
  }
  function startSessionIn(workspace: string | null) {
    navigateToConversation();
    clearHistorySearch();
    if (workspace) {
      void controller.startNewSession(workspace);
      promptInput.focus();
    } else openWorkspacePickerSync(shell, "create", sidebarDirectory);
  }
  function openSettings(section?: string, opener?: HTMLElement) {
    settingsOpener = opener ?? "open-settings";
    settingsDialog.open(section);
  }
  const sidebarDirectory = composition.handles["sidebar.workspaces.directoryFlow"];
  const workspaceAdd = (() => {
    const group = doc.createElement("fieldset");
    const add = doc.createElement("button");
    add.type = "button";
    add.className = "rsi-btn";
    add.dataset.action = "add-workspace";
    add.append(icon(doc, "folder-plus"));
    function open() {
      if (group.disabled) return;
      group.disabled = true;
      openWorkspacePickerSync(shell, "recent", sidebarDirectory, undefined, () => {
        group.disabled = false;
      });
    }
    add.onclick = open;
    const extras = doc.createElement("div");
    group.append(add, extras);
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
      shell.append(dialog);
      dialog.showModal();
    }
    const showActions = slotList<true>(extras, slots, "sidebar.workspaces.header.action", (item, host) =>
      slots.mountContribution(item, host, `workspace-action:${item.pluginId}:${item.id}`, isActionValid => ({
        get busy() { return group.disabled; },
        async addWorkspace(path: string) {
          if (!isActionValid() || group.disabled) return false;
          group.disabled = true;
          try {
            const ws = await controller.registerWorkspace({kind:"local"}, path);
            if (!isActionValid()) return false;
            startSessionIn(ws);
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
  })();
  const searchBtn = doc.createElement("button");
  searchBtn.type = "button";
  searchBtn.className = "rsi-btn-ghost";
  searchBtn.dataset.action = "search-history";
  searchBtn.append(icon(doc, "search"));
  searchBtn.onclick = searchConversations;
  function localizeShortcutButtons() {
    searchBtn.setAttribute("aria-label", t("history.title"));
    workspaceAdd.add.setAttribute("aria-label", t("workspace.add"));
    settingsSlot.localize();
    shortcuts.localizeButtons();
  }
  const sidebarScroll = doc.createElement("div");
  sidebarScroll.className = "rsi-sidebar-scroll";
  const sidebarScrollFade = doc.createElement("div");
  sidebarScrollFade.className = "rsi-sidebar-scroll-fade";
  sidebarScrollFade.setAttribute("aria-hidden", "true");
  const directorySection = doc.createElement("div");
  directorySection.className = "rsi-sidebar-directory";
  let historySearch: ReturnType<typeof createHistorySearch> | undefined;
  function directoryToolbar() {
    const element = doc.createElement("div");
    element.className = "rsi-workspace-actions";
    const heading = doc.createElement("h2");
    heading.className = "rsi-section-label";
    const options = doc.createElement("button");
    options.type = "button";
    options.className = "rsi-btn-ghost";
    options.dataset.action = "session-view-options";
    options.setAttribute("aria-haspopup", "menu");
    options.setAttribute("aria-expanded", "false");
    options.append(icon(doc, "sliders"));
    const menu = doc.createElement("div");
    menu.className = "rsi-directory-options";
    menu.setAttribute("role", "menu");
    menu.hidden = true;
    const material = doc.createElement("div");
    material.className = "rsi-menu-material";
    material.setAttribute("aria-hidden", "true");

    let detachDismiss: (() => void) | undefined;
    function parkClosedMenu() {
      menu.replaceChildren(groupFlat.btn);
      if (menu.parentNode !== element) element.append(menu);
    }
    function closeMenu(restoreFocus = false) {
      if (menu.hidden) return;
      menu.hidden = true;
      options.setAttribute("aria-expanded", "false");
      detachDismiss?.();
      detachDismiss = undefined;
      parkClosedMenu();
      if (restoreFocus) options.focus();
    }
    function positionMenu() {
      const rect = options.getBoundingClientRect();
      const barRect = element.getBoundingClientRect();
      const visualBottom = rect.height > 32 ? rect.top + (rect.height + 28) / 2 : rect.bottom;
      const visualTop = rect.height > 32 ? rect.top + (rect.height - 28) / 2 : rect.top;
      const anchorRight = Math.min(window.innerWidth - 12, Math.round(barRect.right - (window.innerWidth < 768 ? 37 : 36)));
      const h = menu.offsetHeight || 352;
      const w = menu.offsetWidth || 200;
      const top = visualBottom + 4 + h <= window.innerHeight - 12
        ? visualBottom + 4
        : Math.max(12, visualTop - h - 4);
      menu.style.right = "auto";
      menu.style.left = Math.max(12, Math.min(anchorRight - w, window.innerWidth - w - 12)) + "px";
      menu.style.top = Math.round(top) + "px";
    }
    function openMenu() {
      menu.replaceChildren(...menuItems);
      if (menu.parentNode !== doc.body) doc.body.append(menu);
      syncOptions();
      menu.hidden = false;
      options.setAttribute("aria-expanded", "true");
      positionMenu();
      const onPointerDown = (event: PointerEvent) => {
        const target = event.target as Node | null;
        if (target && (menu.contains(target) || options.contains(target))) return;
        closeMenu();
      };
      const onKeyDown = (event: KeyboardEvent) => {
        if (event.key === "Escape") {
          event.preventDefault();
          event.stopPropagation();
          closeMenu(true);
          return;
        }
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp" && event.key !== "Home" && event.key !== "End") return;
        const items = Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]:not(:disabled)'));
        if (!items.length) return;
        const idx = items.indexOf(doc.activeElement as HTMLButtonElement);
        const next = event.key === "Home" ? 0 : event.key === "End" ? items.length - 1
          : idx < 0 ? 0 : (idx + (event.key === "ArrowDown" ? 1 : items.length - 1)) % items.length;
        event.preventDefault();
        items[next]?.focus();
      };
      doc.addEventListener("pointerdown", onPointerDown, true);
      doc.addEventListener("keydown", onKeyDown, true);
      detachDismiss = () => {
        doc.removeEventListener("pointerdown", onPointerDown, true);
        doc.removeEventListener("keydown", onKeyDown, true);
      };
    }
    options.onclick = () => {
      if (menu.hidden) openMenu();
      else closeMenu();
    };

    const groupHeading = doc.createElement("div");
    groupHeading.className = "rsi-directory-options-heading";
    const orderHeading = doc.createElement("div");
    orderHeading.className = "rsi-directory-options-heading";
    const filterHeading = doc.createElement("div");
    filterHeading.className = "rsi-directory-options-heading";

    function makeRadio(glyph: WorkbenchIcon, onSelect: () => void, action?: string) {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.setAttribute("role", "menuitemradio");
      if (action) btn.dataset.action = action;
      const lead = doc.createElement("span");
      lead.className = "rsi-directory-option-icon";
      lead.setAttribute("aria-hidden", "true");
      lead.append(icon(doc, glyph));
      const text = doc.createElement("span");
      text.className = "rsi-directory-option-label";
      const check = doc.createElement("span");
      check.className = "rsi-option-check";
      check.setAttribute("aria-hidden", "true");
      check.append(icon(doc, "check"));
      btn.append(lead, text, check);
      btn.onclick = () => {
        closeMenu();
        onSelect();
        syncOptions();
      };
      return { btn, text };
    }

    const groupWorkspace = makeRadio("folder", () => workspaceBrowser.setViewOptions({ groupBy: "workspace" }), "group-workspace");
    const groupTree = makeRadio("workspace-tree", () => workspaceBrowser.setViewOptions({ groupBy: "workspace-tree" }), "group-workspace-tree");
    const groupFlat = makeRadio("flat-list", () => {
      const current = workspaceBrowser.getGroupBy();
      workspaceBrowser.setViewOptions({ groupBy: current === "flat" ? "workspace" : "flat" });
    }, "toggle-session-grouping");

    const orderManual = makeRadio("chevrons-up-down", () => workspaceBrowser.setViewOptions({ orderBy: "manual" }), "order-manual");
    const orderUpdated = makeRadio("clock", () => workspaceBrowser.setViewOptions({ orderBy: "updated" }), "order-updated");

    const filterHide = makeRadio("archive-off", () => workspaceBrowser.setViewOptions({ archivedFilter: "default" }), "filter-hide-archived");
    const filterShow = makeRadio("queue", () => workspaceBrowser.setViewOptions({ archivedFilter: "show" }), "filter-show-archived");
    const filterOnly = makeRadio("archive-check", () => workspaceBrowser.setViewOptions({ archivedFilter: "only" }), "filter-only-archived");

    function syncOptions() {
      const { groupBy, orderBy, archivedFilter } = workspaceBrowser.getViewOptions();
      heading.textContent = t(groupBy === "flat" ? "nav.sessionList" : "nav.workspaceList");
      groupFlat.btn.dataset.groupMode = groupBy;
      groupWorkspace.btn.setAttribute("aria-checked", String(groupBy === "workspace"));
      groupTree.btn.setAttribute("aria-checked", String(groupBy === "workspace-tree"));
      groupFlat.btn.setAttribute("aria-checked", String(groupBy === "flat"));
      orderManual.btn.setAttribute("aria-checked", String(orderBy === "manual"));
      orderUpdated.btn.setAttribute("aria-checked", String(orderBy === "updated"));
      filterHide.btn.setAttribute("aria-checked", String(archivedFilter === "default"));
      filterShow.btn.setAttribute("aria-checked", String(archivedFilter === "show"));
      filterOnly.btn.setAttribute("aria-checked", String(archivedFilter === "only"));
    }

    const menuItems = [
      material,
      groupHeading,
      groupWorkspace.btn,
      groupTree.btn,
      groupFlat.btn,
      Object.assign(doc.createElement("div"), { className: "rsi-directory-options-sep", role: "separator" }),
      orderHeading,
      orderManual.btn,
      orderUpdated.btn,
      Object.assign(doc.createElement("div"), { className: "rsi-directory-options-sep", role: "separator" }),
      filterHeading,
      filterHide.btn,
      filterShow.btn,
      filterOnly.btn,
    ];

    element.append(heading, searchBtn, options, workspaceAdd.group);
    parkClosedMenu();
    function localize() {
      options.title = t("nav.viewOptions");
      options.setAttribute("aria-label", options.title);
      menu.setAttribute("aria-label", options.title);
      groupHeading.textContent = t("nav.groupBy.label");
      groupWorkspace.text.textContent = t("nav.groupBy.workspace");
      groupTree.text.textContent = t("nav.groupBy.workspaceTree");
      groupFlat.text.textContent = t("nav.groupBy.flat");
      orderHeading.textContent = t("nav.orderBy.label");
      orderManual.text.textContent = t("nav.orderBy.manual");
      orderUpdated.text.textContent = t("nav.orderBy.updated");
      filterHeading.textContent = t("nav.filterBy.label");
      filterHide.text.textContent = t("nav.filter.hideArchived");
      filterShow.text.textContent = t("nav.filter.showArchived");
      filterOnly.text.textContent = t("nav.filter.onlyArchived");
      syncOptions();
    }
    localize();
    return {element, heading, localize, closeMenu, dispose() { closeMenu(); menu.remove(); }};
  }

  let toolbar: ReturnType<typeof directoryToolbar> | undefined;
  const directoryHost = doc.createElement("div");
  directoryHost.className = "rsi-directory-host";
  let directoryScroll = 0;
  let shortcutScroll = 0;
  function mountDirectory(host: HTMLElement) {
    if (!dock.store.getSnapshot().leftOpen) {
      toolbar?.closeMenu();
      host.replaceChildren(searchBtn);
      return;
    }
    toolbar ??= directoryToolbar();
    if (searchBtn.parentNode !== toolbar.element) toolbar.heading.after(searchBtn);
    const list = workspaceBrowser.root;
    host.replaceChildren(toolbar.element, list);
    workspaceBrowser.render();
    workspaceAdd.show(true);
    if (directoryScroll) list.scrollTop = directoryScroll;
    return () => {
      directoryScroll = workspaceBrowser.getGroupBy() === "flat" ? 0 : list.scrollTop;
      workspaceBrowser.hide();
      workspaceAdd.show(false);
    };
  }
  const directorySlot = composition.handles["sidebar.workspaces"]?.mountOutlet(directoryHost, {
    visible:false, mountFallback:mountDirectory,
    focusOnRemoval:() => (leftAside.querySelector<HTMLButtonElement>('[data-action="toggle-navigation"]') ?? newBtn).focus(),
  });
  function directoryProps(wide: boolean) {
    return (valid: () => boolean) => ({wide, expandSidebar() {
      if (!wide && valid()) toggleNavigation();
    }});
  }
  const wideDirectory = directoryProps(true);
  const railDirectory = directoryProps(false);
  let releaseDirectory: (() => void) | undefined;
  function showDirectory(visible: boolean, wide = true) {
    if (directorySlot) directorySlot.show(visible, wide ? wideDirectory : railDirectory);
    else {
      releaseDirectory?.();
      directoryHost.hidden = !visible;
      releaseDirectory = visible ? mountDirectory(directoryHost) : undefined;
      if (!visible) directoryHost.replaceChildren();
    }
  }
  // A wheel gesture can cross from the panel shortcuts to the list in one step.
  let lastSplit = -Infinity;
  sidebarScroll.addEventListener("wheel", event => {
    if (event.defaultPrevented || event.ctrlKey || event.metaKey || !event.deltaY ||
        Math.abs(event.deltaX) > Math.abs(event.deltaY)) return;
    const rows = historySearch?.scroll ?? workspaceBrowser.root;
    if (!rows.isConnected) return;
    const scale = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? 16
      : event.deltaMode === WheelEvent.DOM_DELTA_PAGE ? sidebarScroll.clientHeight : 1;
    const delta = event.deltaY * scale;
    // Native scrolling cannot take over partway through intercepted momentum.
    if (!event.cancelable || event.timeStamp - lastSplit >= 100) {
      const inList = sidebarScroll.scrollHeight - sidebarScroll.clientHeight - sidebarScroll.scrollTop < 1 &&
        rows.contains(event.target as Node);
      if (inList && (delta > 0 || rows.scrollTop + delta >= 0)) return;
      if (!event.cancelable) {
        if (inList) sidebarScroll.scrollTop += rows.scrollTop + delta;
        return;
      }
    }
    event.preventDefault();
    lastSplit = event.timeStamp;
    const first = delta > 0 ? sidebarScroll : rows;
    const before = first.scrollTop;
    first.scrollTop += delta;
    const rest = delta - (first.scrollTop - before);
    if (delta > 0 && rest > 0) rows.scrollTop += rest;
    if (delta < 0 && rest < 0) sidebarScroll.scrollTop += rest;
  }, {passive:false});
  function clearHistorySearch() {
    if (!historySearch) return;
    historySearch.dispose();
    historySearch.element.remove();
    historySearch = undefined;
    sidebarScroll.removeAttribute("data-search");
    if (dock.store.getSnapshot().leftOpen) {
      showDirectory(true);
      sidebarScroll.scrollTop = shortcutScroll;
    }
  }
  function searchConversations() {
    if (historySearch) {
      historySearch.focus();
      return;
    }
    dismissNotice();
    const opener = doc.activeElement instanceof HTMLElement ? doc.activeElement : null;
    const expand = !dock.store.getSnapshot().leftOpen;
    shortcutScroll = sidebarScroll.scrollTop;
    sidebarScroll.setAttribute("data-search", "");
    historySearch = createHistorySearch(doc, controller, selected => {
      if (expand || (selected && dock.store.getSnapshot().sidebarMode === "drawer")) dock.toggleLeft();
      else clearHistorySearch();
      if (selected) {
        showConversation();
        promptInput.focus();
      } else {
        const previous = opener?.isConnected ? opener : findSidebarControl(leftAside, opener);
        const target = previous ?? directoryHost.querySelector<HTMLElement>(
          ':is(button, a[href], input, [tabindex="0"]):not(:disabled, [hidden], [hidden] *)');
        (target ?? promptInput).focus({preventScroll:true});
      }
    });
    if (expand) dock.toggleLeft();
    else showDirectory(false);
    directorySection.append(historySearch.element);
    historySearch.focus();
  }
  const renderDrawerScrim = () => {
    const dockState = dock.store.getSnapshot();
    const open = (dockState.sidebarMode === "drawer" && dockState.leftOpen) ||
      (dockState.isCompactViewport && panelArea.hidden && dockState.rightOpen);
    if (drawerScrim.hidden === !open) return;
    drawerScrim.hidden = !open;
    mainArea.inert = panelArea.inert = quota.element.inert = bottom.element.inert = open;
    if (desktopMenu) desktopMenu.root.inert = open;
  };

  function focusNavigation() {
    const button = leftAside.inert || leftAside.hidden
      ? desktopMenu?.navigation ?? leading?.element.querySelector("button")
      : leftAside.querySelector<HTMLButtonElement>('[data-action="toggle-navigation"]') ?? desktopMenu?.navigation;
    button?.focus({preventScroll:true});
  }

  let railSlideTimer: ReturnType<typeof setTimeout> | undefined;
  function toggleNavigation() {
    const layout = dock.store.getSnapshot();
    if (layout.sidebarMode !== "drawer" && !doc.defaultView?.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches) {
      clearTimeout(railSlideTimer);
      leftAside.dataset.animating = layout.leftOpen ? "collapse" : "expand";
      railSlideTimer = setTimeout(() => { delete leftAside.dataset.animating; }, 300);
    }
    dock.toggleLeft();
    focusNavigation();
  }
  const navigationToggle = (expanded: boolean) => {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.dataset.action = "toggle-navigation";
    button.setAttribute("aria-expanded", String(expanded));
    button.setAttribute("aria-controls", leftAside.id);
    button.setAttribute("aria-label", t("nav.toggle"));
    button.title = t("nav.toggle");
    button.append(icon(doc, "sidebar"));
    button.addEventListener("click", toggleNavigation);
    return button;
  };

  const desktopMenu = windowMenu
    ? createDesktopMenu(doc, bridge, navigationToggle(dock.store.getSnapshot().leftOpen), startSession,
        () => { settingsOpener = "application-menu"; settingsDialog.open(); }, toggleShortcuts,
        () => controller.store.setState(s => ({...s, lastError:t("desktop.menuFailed")})))
    : undefined;
  if (desktopMenu) shell.prepend(desktopMenu.root);
  const dragTarget = desktopMenu?.root ?? topbar;
  dragTarget.dataset.rsiDragRegion = "deep";
  const unsubTitlebarDrag = bridge.isDesktop ? bridge.bindTitlebarDrag?.(dragTarget) : undefined;
  const panels = sidebarPanels(doc, slots, () => openPanel("plugins"), () => openPanel("schedules"),
    pluginMenu, panelArea.id, openPanel, () => showConversation(true));
  const brandBar = doc.createElement("div");
  brandBar.className = "rsi-brand-bar";
  const brand = doc.createElement("button");
  brand.type = "button";
  brand.className = "rsi-btn-ghost rsi-brand";
  brand.dataset.action = "brand-new-session";
  brand.onclick = startSession;
  let connectionNotice: HTMLElement | undefined;
  let connectionDelay: ReturnType<typeof setTimeout> | undefined;
  function showConnection() {
    clearTimeout(connectionDelay);
    const {connected, signInRequired} = controller.store.getSnapshot();
    if (signInRequired) {
      connectionNotice?.remove();
      connectionNotice = undefined;
      return;
    }
    if (connected) {
      if (!connectionNotice) return;
      if (connectionNotice.contains(doc.activeElement)) promptInput.focus();
      connectionNotice.textContent = t("status.connected");
      connectionDelay = setTimeout(() => {
        connectionNotice?.remove();
        connectionNotice = undefined;
      }, 1800);
      return;
    }
    if (!connectionNotice) {
      connectionNotice = doc.createElement("div");
      connectionNotice.className = "rsi-connection";
      connectionNotice.setAttribute("role", "status");
      errorBanner.before(connectionNotice);
    }
    const retry = doc.createElement("button");
    retry.type = "button";
    retry.className = "rsi-btn-ghost";
    retry.dataset.action = "reconnect";
    retry.textContent = t("status.reconnect");
    retry.onclick = async () => {
      retry.disabled = true;
      try { await controller.mux.connect(); }
      catch { retry.disabled = false; } // The transport owns backoff and sign-in state.
    };
    connectionNotice.replaceChildren(t("status.reconnecting"),retry);
  }
  if (!controller.store.getSnapshot().connected) connectionDelay = setTimeout(showConnection, 1000);
  const newBtn = doc.createElement("button");
  newBtn.type = "button";
  newBtn.className = "rsi-btn rsi-new-session";
  newBtn.dataset.action = "new-session";
  const newSessionMask = doc.createElement("span");
  newSessionMask.className = "rsi-new-session-mask";
  const newSessionContent = doc.createElement("span");
  newSessionContent.className = "rsi-new-session-content";
  const newSessionLabel = doc.createElement("span");
  newSessionContent.append(icon(doc, "new-chat"), newSessionLabel);
  newSessionMask.append(newSessionContent);
  const newSessionKeys = doc.createElement("kbd");
  newSessionKeys.className = "rsi-new-session-shortcut";
  newSessionKeys.setAttribute("aria-hidden", "true");
  newBtn.append(newSessionMask, newSessionKeys);
  newBtn.addEventListener("click", startSession);
  const newAction = composition.handles["sidebar.session.action"]?.mountOutlet(doc.createElement("div"), {
    children:newBtn, visible:false,
  });
  const badge = singleRootSlot(composition.handles, "sidebar.toggle.badge", doc.createElement("span"));
  badge.element.id = "rsi-sidebar-badge";
  const footerShortcuts = doc.createElement("button");
  footerShortcuts.type = "button";
  footerShortcuts.className = "rsi-btn-ghost rsi-full";
  footerShortcuts.dataset.action = "open-shortcuts";
  footerShortcuts.onclick = toggleShortcuts;
  const logoutBtn = doc.createElement("button");
  logoutBtn.type = "button";
  logoutBtn.className = "rsi-btn-ghost rsi-full";
  logoutBtn.dataset.action = "logout";
  settingsSlot.menu.append(footerShortcuts, logoutBtn);
  const footer = doc.createElement("div");
  footer.className = "rsi-sidebar-footer";
  const logoutStatus = doc.createElement("p");
  logoutStatus.className = "rsi-muted-note";
  logoutStatus.setAttribute("role", "alert");
  logoutStatus.hidden = true;
  let logoutConfirmation: HTMLDialogElement | undefined;
  logoutBtn.onclick = () => {
    logoutStatus.hidden = true;
    if (!controller.hasUnsentDrafts() && !submittingCommand) {
      void signOut();
      return;
    }
    logoutConfirmation = showConfirmation(doc, {
      action: "confirm-logout",
      title: t("nav.logoutTitle"),
      message: t("nav.logoutDrafts"),
      confirm: t("nav.disconnect"),
      danger: true,
    }, confirmed => {
      logoutConfirmation = undefined;
      if (confirmed) void signOut();
    });
  };
  async function signOut() {
    logoutBtn.disabled = true;
    try {
      const deviceId = controller.mux.deviceId;
      if (deviceId) {
        const response = await fetch("/api/v2/logout", {
          method: "POST",
          credentials: "same-origin",
          headers: {"x-rsi-csrf":"1", "x-rsi-expected-device":deviceId},
        });
        if (response.ok) {
          controller.questionDrafts.signOut();
          controller.attention.disconnect();
          location.replace("/");
          return;
        }
      }
    } catch { /* The listener may have received the request before the connection closed. */ }
    logoutBtn.disabled = false;
    logoutStatus.hidden = false;
    if (doc.activeElement === doc.body) settingsSlot.more.focus();
  }
  const headerNavigation = desktopMenu ? undefined : navigationToggle(false);
  const leading = headerNavigation && singleRootSlot(composition.handles, "shell.leading",
    doc.createElement("div"), headerNavigation, valid => ({
      controls:leftAside.id,
      toggleSidebar() { if (valid()) toggleNavigation(); },
    }), () => queueMicrotask(() => {
      if (doc.activeElement === doc.body) focusNavigation();
    }));
  let railToggle: HTMLButtonElement | undefined;
  let sidebarToggle: HTMLButtonElement | undefined;
  function placeHeaderSessionButton() {
    if (!bridge.isDesktop || (!leftAside.hidden && !leftAside.inert)) return;
    const toggle = desktopMenu?.navigation ?? leading?.element;
    if (toggle && toggle.nextElementSibling !== newBtn) toggle.after(newBtn);
  }
  const renderSidebarFrame = () => {
    const dockState = dock.store.getSnapshot();
    (desktopMenu?.navigation ?? headerNavigation)?.setAttribute("aria-expanded", String(dockState.leftOpen));
    const drawer = dockState.sidebarMode === "drawer";
    const reuseDrawer = drawer && leftAside.classList.contains("is-drawer");
    if (desktopMenu) desktopMenu.navigation.hidden = drawer && dockState.leftOpen;
    const rail = !desktopMenu && !drawer && !dockState.leftOpen;
    if (!dockState.leftOpen) {
      clearHistorySearch();
      // Suspend the virtual directory while the drawer is closed.
      showDirectory(rail, false);
    }
    sidebarSize.divider.setAttribute("aria-label", t("dock.resizeNavigation"));
    leftAside.classList.toggle("is-drawer", drawer);
    leftAside.inert = drawer && !dockState.leftOpen;
    if (drawer) {
      leftAside.setAttribute("role", "dialog");
      if (dockState.leftOpen) leftAside.setAttribute("aria-modal", "true");
      else leftAside.removeAttribute("aria-modal");
    } else {
      leftAside.removeAttribute("role");
      leftAside.removeAttribute("aria-modal");
    }
    leftAside.hidden = !dockState.leftOpen && !rail && !drawer;
    leftAside.classList.toggle("is-rail", rail);
    const visible = !leftAside.inert && !leftAside.hidden;
    panels.setLayout(visible ? !rail : undefined);
    badge.show(rail);
    newAction?.show(visible, rail ? railSidebar : expandedSidebar);
    renderDrawerScrim();
    const newSession = t("nav.newSession");
    newSessionLabel.textContent = newSession;
    newBtn.title = newSession;
    newBtn.setAttribute("aria-label", newSession);
    brand.setAttribute("aria-label", t("app.title") + " · " + newSession);

    if (!reuseDrawer) leftAside.replaceChildren();
    if (leftAside.hidden) {
      placeHeaderSessionButton();
      showFooterSlots(undefined);
      settingsSlot.show();
      sidebarMark.show(false);
      sidebarName.show(false);
      return;
    }

    if (!reuseDrawer) footer.replaceChildren(footerOutlet, settingsSlot.element);
    if (rail) {
      if (!railToggle) {
        railToggle = navigationToggle(false);
        railToggle.append(badge.element);
        railToggle.setAttribute("aria-describedby", badge.element.id);
      }
      railToggle.prepend(sidebarMark.element);
      leftAside.append(railToggle, newAction?.element ?? newBtn, panels.root, directoryHost, footer);
      settingsSlot.show(false);
      showFooterSlots(false);
      sidebarName.show(false);
      sidebarMark.show(true);
      return;
    }

    if (!reuseDrawer) {
      brand.replaceChildren(sidebarMark.element, sidebarName.element);
      brandBar.replaceChildren(brand);
      if (!desktopMenu || drawer) brandBar.append(sidebarToggle ??= navigationToggle(true));
    }

    const disconnectLabel = t("nav.disconnect");
    logoutBtn.title = disconnectLabel;
    logoutBtn.setAttribute("aria-label", disconnectLabel);
    logoutBtn.replaceChildren(icon(doc, "sign-out"), disconnectLabel);
    footerShortcuts.replaceChildren(icon(doc, "keyboard"), t("shortcuts.title"));
    logoutStatus.textContent = t("nav.logoutFailed");
    if (!reuseDrawer) {
      footer.append(settingsSlot.more, settingsSlot.menu, logoutStatus);
      if (directoryHost.parentElement !== directorySection) directorySection.prepend(directoryHost);
      sidebarScroll.replaceChildren(panels.root, directorySection, sidebarScrollFade);
      leftAside.append(brandBar, newAction?.element ?? newBtn, sidebarScroll, footer);
    }
    if (drawer && !dockState.leftOpen) {
      placeHeaderSessionButton();
      settingsSlot.show();
      showFooterSlots(undefined);
      sidebarMark.show(false);
      sidebarName.show(false);
      return;
    } else {
      if (bridge.isDesktop && !newAction && newBtn.parentNode !== leftAside) brandBar.after(newBtn);
      showDirectory(!historySearch);
    }
    settingsSlot.show(true);
    showFooterSlots(true);
    sidebarMark.show(true);
    sidebarName.show(true);
  };
  const renderLeftSidebar = (directoryOnly = false) => {
    const directory = workspaceBrowser.root;
    if (directoryOnly && !leftAside.contains(directory)) return;
    const region = directoryOnly ? directory : leftAside;
    const focused = doc.activeElement instanceof HTMLElement && region.contains(doc.activeElement) ? doc.activeElement : null;
    if (directoryOnly) workspaceBrowser.render();
    else {
      const scrollTop = directory.scrollTop;
      renderSidebarFrame();
      if (scrollTop) directory.scrollTop = scrollTop;
    }
    if (focused && focused !== doc.activeElement) {
      (leftAside.contains(focused) ? focused : findSidebarControl(leftAside, focused))?.focus({preventScroll:true});
    }
  };

  function prepareReviewOpen(tab: RightDockTab, explicit: boolean): boolean {
    if (tab.kind !== "builtin" || tab.tab !== "review") return false;
    void loadReviewLinesModule();
    if (!explicit && controller.store.getSnapshot().reviewStatus !== "idle") return false;
    if (
      slots.contributionsFor("sidebar.right.pane.tab").length ||
      slots.contributionsFor("rightbar").length ||
      slots.contributionsFor("rightbar.session").length
    ) {
      return false;
    }
    void controller.loadDiffReview();
    return true;
  }

  function activateInspectorTab(tab: RightDockTab, explicit: boolean) {
    if (tab.kind !== "builtin" || rightbar?.covered || primaryHost()?.custom) return;
    if (tab.tab === "review") {
      void loadReviewLinesModule();
      if (explicit || controller.store.getSnapshot().reviewStatus === "idle") void controller.loadDiffReview();
    }
  }

  const tools = doc.createElement("button");
  tools.type = "button";
  tools.className = "rsi-btn-ghost rsi-tools-trigger";
  const inspectorOpener = iconButton("sidebar", t("dock.expand"), () => toggleInspector());
  inspectorOpener.className = "rsi-btn-ghost";
  inspectorOpener.dataset.action = "open-inspector";
  inspectorOpener.setAttribute("aria-controls", rightAside.id);
  function toggleInspector(tab?: RightDockTab) {
    const before = dock.store.getSnapshot();
    const opening = !(before.rightOpen && (!tab || rightDockTabEquals(before.rightTab, tab)));
    const reviewStarted = opening && prepareReviewOpen(tab ?? before.rightTab, tab !== undefined);
    dock.toggleRight(tab);
    const {rightOpen, rightTab} = dock.store.getSnapshot();
    if (rightOpen) {
      rightAside.querySelector<HTMLButtonElement>('[data-action="close-inspector"]')?.focus();
      if (!reviewStarted) activateInspectorTab(rightTab, tab !== undefined);
    } else {
      (inspectorOpener.isConnected ? inspectorOpener : tools).focus();
    }
  }

  function closeDrawer() {
    if (!rightAside.hidden) toggleInspector();
    else toggleNavigation();
  }

  const unpinnedViews = new Set<string>();
  let views: ReturnType<typeof createConversationViews> | undefined;

  function openLocalSessionWorkspace() {
    const path = controller.store.getSnapshot().activeSessionId ? controller.localSessionWorkspace ?? null : null;
    if (!path) return;
    const {apps, choice, busy} = localLauncher.state.getSnapshot();
    if (busy) return;
    const chosen = apps.find(app => app.id === choice) ?? apps[0];
    if (!chosen) return;
    void localLauncher.launch(path, chosen, false).then(notice => {
      if (notice) controller.store.setState(s => ({ ...s, lastError: t(notice) }));
    });
  }

  const jobsButton = doc.createElement("button");
  jobsButton.type = "button";
  jobsButton.className = "rsi-btn-ghost rsi-session-jobs";
  jobsButton.dataset.action = "open-session-jobs";
  jobsButton.onclick = () => {
    openNativeInspector("tasks");
    rightAside.querySelector<HTMLElement>('[data-section="background-jobs"]')?.focus();
  };
  const island = doc.createElement("div");
  island.className = "rsi-session-island";
  island.append(sessionPanel.toggleButton, jobsButton);
  let observations: SessionObservations | undefined;
  const headerActions = doc.createElement("div");
  const showHeaderActions = slotList<string>(headerActions, slots, "conversation.session.header.actions",
    (item, host) => slots.mountContribution(item, host, `header:${item.pluginId}:${item.id}`),
    {focusOnRemoval: () => tools.focus()});
  const releasePresetLabel = slots.register({
    slot:"conversation.session.header.actions", id:"agent-preset", pluginId:"workbench", order:-10,
    render: host => mountPresetLabel(host, observations!.preset),
  });
  function bindPermission() {
    const state = controller.store.getSnapshot();
    const canPrepare = state.activeWorkspaceId && state.connected && controller.hostOwner.getSnapshot();
    permissionPresets.bind(
      observations,
      observations || canPrepare ? state.draft : undefined,
      controller.setup.store.getSnapshot().defaultPermission,
    );
  }
  function updatePermission() {
    if (permissionPresets.button.parentNode) bindPermission();
    sessionPanel.setSandbox(observations?.permission.getSnapshot()?.value.sandbox ?? "");
  }
  function updateTeam() {
    if (modelButton.parentNode) teamMode.bind(observations);
    const board = observations?.team.getSnapshot()?.value;
    sessionPanel.setTeam(observations?.target, board);
  }
  let unsubscribeObservations: (() => void) | undefined;
  let leaving: SessionObservations | undefined;
  function updatePlanMode() {
    const active = Boolean(observations?.plan.getSnapshot());
    refreshHint();
    if (!active && planOutlet.contains(doc.activeElement)) promptInput.focus();
    if (active === planOutlet.hidden) {
      if (planSlot) planSlot.show(active);
      else planOutlet.hidden = !active;
    }
    if (!active) {
      leaving = undefined;
      return;
    }
    planLabel.textContent = t("composer.planActive");
    planButtonLabel.data = t("composer.planChip");
    leavePlan.setAttribute("aria-label", t("composer.leavePlan"));
    leavePlan.title = t("composer.leavePlan");
    leavePlan.hidden = observations?.owner.getSnapshot() !== true;
    planLabel.hidden = !leavePlan.hidden;
    leavePlan.setAttribute("aria-disabled", String(leaving === observations));
    observations?.requestOwner();
  }
  leavePlan.onclick = async () => {
    const current = observations;
    const revision = current?.plan.getSnapshot();
    if (!current || !revision || leaving === current) return;
    leaving = current;
    updatePlanMode();
    const accepted = await controller.executeSessionCommand("rsi.plan-policy.command", "off", revision);
    if (!accepted && leaving === current) {
      leaving = undefined;
      updatePlanMode();
    }
  };
  function updateTodos() { todoDock.update(observations?.todos.getSnapshot() ?? null); }
  let jobList: ReturnType<typeof createBackgroundJobs> | undefined;
  const noJobs = doc.createElement("p");
  noJobs.setAttribute("role", "status");
  let tasksHost: HTMLElement | undefined;
  function syncJobList(refresh = false) {
    const snapshot = observations?.jobs.getSnapshot();
    const inPanel = sessionPanel.hasNativeBody() &&
      (snapshot?.active.length || snapshot?.finished.length || snapshot?.error);
    const host = tasksHost ?? (inPanel ? sessionPanel.panel : null);
    if (tasksHost) {
      noJobs.hidden = Boolean(snapshot?.error || snapshot?.active.length || snapshot?.finished.length);
      if (!noJobs.hidden) noJobs.textContent = t(snapshot === null ? "workspace.loading" : "tasks.noJobs");
    }
    if (jobList && (!host || observations?.target !== jobList.target)) {
      jobList.dispose();
      jobList = undefined;
    }
    if (tasksHost || !host) sessionPanel.showJobs();
    if (!observations || !host) return;
    if (!jobList) {
      jobList = createBackgroundJobs(doc, controller.mux, observations);
      refresh = true;
    }
    if (refresh) jobList.refresh();
    if (tasksHost) {
      if (jobList.region.parentNode === host) return;
      jobList.fold();
      delete jobList.region.dataset.panelSection;
      host.prepend(jobList.region);
    } else if (snapshot) {
      sessionPanel.showJobs({ region:jobList.region, active:snapshot.active.length,
        total:snapshot.active.length + snapshot.finished.length, fold:jobList.fold });
    }
  }
  function updateJobCount() {
    syncJobList(true);
    const count = observations?.jobs.getSnapshot()?.active.length ?? 0;
    if (!count && doc.activeElement === jobsButton) {
      tools.focus();
    }
    jobsButton.hidden = count === 0;
    if (count) {
      const label = t("tasks.activeJobs", {count});
      if (jobsButton.textContent !== label) jobsButton.textContent = label;
    }
  }
  function observationsFor(sessionId: string | null) {
    if ((observations?.target ?? null) !== sessionId) {
      unsubscribeObservations?.();
      observations?.dispose();
      preset.project();
      observations = sessionId ? observeSession(controller, sessionId) : undefined;
      if (observations) {
        const {target, preset: published} = observations;
        const stopPreset = published.subscribe(() => preset.project(target,published.getSnapshot()));
        const stopJobs = observations.jobs.subscribe(updateJobCount);
        const stopPlan = observations.plan.subscribe(updatePlanMode);
        const stopTeam = observations.team.subscribe(updateTeam);
        const stopTodos = observations.todos.subscribe(updateTodos);
        const stopPermission = observations.permission.subscribe(updatePermission);
        unsubscribeObservations = () => { stopPreset(); stopJobs(); stopPlan(); stopTeam(); stopTodos(); stopPermission(); };
      } else unsubscribeObservations = undefined;
      updateJobCount();
      updateTodos();
      updatePlanMode();
      updateTeam();
      if (observations) updatePermission();
    }
    return observations;
  }
  function syncObservations(state: WorkbenchModelState) {
    const scope = state.activeSummary?.draftKind ? "draft" : state.historyLoaded ? "published" : null;
    const current = observationsFor(state.activeSessionId);
    if (current) current.setScope(state.connected ? scope : null);
    else updatePermission();
    showHeaderActions(current?.target);
    showInputDock(state.activeSessionId ?? undefined);
    goalBar.bind(state.connected && scope ? current : undefined);
  }

  const exportActions = (["markdown", "json"] as const).map(fmt => {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.dataset.action = "export-" + fmt;
    button.addEventListener("click", async () => {
      button.parentElement?.hidePopover();
      if (bridge.isDesktop) {
        for (const action of exportActions) action.button.disabled = true;
        try {
          await controller.exportActiveSession(fmt);
        } finally {
          for (const action of exportActions) action.button.disabled = false;
        }
        return;
      }
      const picker = saveFilePicker(doc);
      void controller.exportActiveSession(fmt, {
        openWritable: picker ? async suggestedName => {
          const handle = await picker({
            suggestedName,
            types: [fmt === "json"
              ? {description:"JSON Document", accept:{"application/json":[".json"]}}
              : {description:"Markdown Document", accept:{"text/markdown":[".md"]}}],
          });
          return handle ? handle.createWritable() : null;
        } : undefined,
      });
    });
    return { button, label: fmt === "markdown" ? "MD" : "JSON" };
  });

  let extensions: { close(): void } | undefined;
  const identity = doc.createElement("div");
  identity.className = "rsi-conversation-identity";
  const focusHeaderFallback = () =>
    (tools.isConnected ? tools : inspectorOpener.isConnected ? inspectorOpener : promptInput).focus({
      preventScroll: true,
    });
  const headerLeading = doc.createElement("div");
  headerLeading.className = "rsi-contributed-controls";
  composition.handles["conversation.header.leading"]?.mountOutlet(headerLeading, {
    focusOnRemoval: focusHeaderFallback,
  });
  const headerUtilities = controls("conversation.session.header.utilities", tools);
  const headerCorner = controls("conversation.session.header.corner", tools);
  const dockToggles = doc.createElement("div");
  dockToggles.className = "rsi-inspector-choices";
  dockToggles.popover = "auto";
  tools.popoverTargetElement = dockToggles;
  let openInSubmenu: ReturnType<typeof createContextMenu> | undefined;
  dockToggles.addEventListener("beforetoggle", event => {
    if (event.newState !== "open") {
      openInSubmenu?.close();
      if (dockToggles.contains(doc.activeElement)) tools.focus({preventScroll:true});
      return;
    }
    if (!dockToggles.firstChild) buildChoices();
    dockToggles.querySelector("[autofocus]")?.removeAttribute("autofocus");
    dockToggles.querySelector("button:enabled")?.setAttribute("autofocus", "");
  });
  let lastLocalAppsCount = localLauncher.state.getSnapshot().apps.length;
  const unsubLocalLauncher = localLauncher.state.subscribe(() => {
    const count = localLauncher.state.getSnapshot().apps.length;
    if (count === lastLocalAppsCount) return;
    lastLocalAppsCount = count;
    if (!dockToggles.firstChild) return;
    const wasOpen = dockToggles.matches(":popover-open");
    openInSubmenu?.close();
    dockToggles.replaceChildren();
    if (wasOpen) buildChoices();
  });

  function clearChoices() {
    if (!dockToggles.firstChild) return;
    openInSubmenu?.close();
    if (dockToggles.matches(":popover-open")) dockToggles.hidePopover();
    dockToggles.replaceChildren();
  }

  let activeHeader: HTMLElement | undefined;

  function syncHeader(_host: HTMLElement | null, restore: boolean) {
    const target = !sharedHeader.hidden ? sharedHeader : !sessionHeader.hidden ? sessionHeader : undefined;
    if (target !== activeHeader) {
      restore ||= topbar.contains(doc.activeElement);
      activeHeader = target;
      if (target) topbar.querySelector<HTMLElement>(":popover-open")?.hidePopover();
      topbar.hidden = !!target;
      replacement.hidden = !target;
      syncHeaderEdges(dock.store.getSnapshot());
    }
    if (restore) {
      if (target) {
        (
          target.querySelector<HTMLElement>('button:enabled, a[href], input:enabled, [tabindex="0"]') ??
          promptInput
        ).focus({ preventScroll: true });
      } else {
        focusHeaderFallback();
      }
    }
  }

  const scopedHeader = composition.handles["conversation.session.header"]?.mountOutlet(sessionHeader, {
    visible:false, props:() => ({hideChrome:isBlank(controller.store.getSnapshot())}),
    onSelection:syncHeader,
  });
  const shared = composition.handles["conversation.header"]?.mountOutlet(sharedHeader, {
    onSelection(host, restore) {
      scopedHeader?.show(!host);
      syncHeader(host, restore);
    },
  });
  if (!shared) scopedHeader?.show(true);

  function syncHeaderEdges(state: DockLayoutState) {
    const native = identity.parentNode ? identity : topbar;
    const row = activeHeader === sessionHeader ? replacement : native;
    if (headerLeading.parentNode !== row && (identity.parentNode || topbar.isConnected)) {
      const anchor = row === replacement ? sessionHeader : identity.parentNode ? conversationHeading : inspectorOpener.parentNode === row ? inspectorOpener : null;
      row.insertBefore(headerLeading, anchor);
    }
    if (leading) {
      const drawer = state.sidebarMode === "drawer";
      if (!activePanel) {
        const parent = activeHeader ? replacement : native;
        if (!drawer) leading.element.remove();
        else if (leading.element.parentNode !== parent) {
          parent.prepend(leading.element);
          placeHeaderSessionButton();
        }
      }
      leading.show(drawer);
    }
    if (state.rightOpen) {
      inspectorOpener.remove();
    } else if (identity.parentNode) {
      if (inspectorOpener.parentNode !== identity) identity.insertBefore(inspectorOpener, headerCorner);
    } else if (inspectorOpener.parentNode !== topbar) {
      topbar.append(inspectorOpener);
    }
  }

  const renderTopbar = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();

    syncObservations(state);
    topbar.replaceChildren();
    clearChoices();

    identity.replaceChildren();
    inspectorOpener.title = t("dock.expand");
    inspectorOpener.setAttribute("aria-label", t("nav.workspaceInspector"));
    tools.dataset.action = "conversation-actions";
    tools.title = t("view.moreActions");
    tools.setAttribute("aria-label", tools.title);
    tools.replaceChildren(icon(doc, "more"));
    if (state.activeSessionId) {
      if (controller.localSessionWorkspace) void localLauncher.load();
      renderConversationTitle();
      identity.append(conversationHeading, lineageHost, headerActions, island, headerUtilities, tools, headerCorner);
      topbar.append(identity);
      mainArea.setAttribute("aria-labelledby", conversationHeading.id);
      if (views) views.refresh();
      else views = createConversationViews({
        controller, slots, mainArea, transcript, unpinned:unpinnedViews,
        actions:composition.handles["conversation.session.header.views.actions"],
        covered: () => !!reading,
        onVisibilityChange: syncNativeReading,
        onPrewarm: id => {
          if (id === "trajectory") {
            const warmNow = (mod: NonNullable<typeof trajectoryModCache>) => {
              if (workbenchDisposed) return;
              const snap = controller.store.getSnapshot();
              if (!snap.activeSessionId) return;
              trajectory ??= mod.createTrajectoryView(
                trajectoryTools, trajectoryFilter, filterStatus, transcript, controller, revealRecord, () => {
                  foldRevision++;
                  renderTranscript(false, false, true);
                },
              );
              if (snap.entries.length && !trajectoryQuery) {
                durableRows.prewarmTrajectory(snap.entries);
              }
            };
            if (trajectoryModCache) warmNow(trajectoryModCache);
            else void loadTrajectoryViewModule().then(warmNow);
          }
        },
      });
      topbar.append(views.element);
      transcript.setAttribute("role", "tabpanel");
      transcript.tabIndex = 0;
      topbar.append(dockToggles);
    } else {
      syncDocumentTitle();
      mainArea.removeAttribute("aria-labelledby");
      transcript.removeAttribute("role");
      transcript.removeAttribute("aria-labelledby");
      transcript.tabIndex = -1;
      syncNativeVisibility();
    }

    syncHeaderEdges(dockState);
  };

  function buildChoices() {
    const { activeSessionId } = controller.store.getSnapshot();
    if (!activeSessionId) return;

    for (const { button, label } of exportActions) {
      button.textContent = `${t("view.export")} (${label})`;
      dockToggles.appendChild(button);
    }

    const localPath = controller.localSessionWorkspace ?? null;
    if (localPath) {
      void localLauncher.load();
      const { apps, busy } = localLauncher.state.getSnapshot();
      if (apps.length > 0) {
        const sep = doc.createElement("hr");
        sep.className = "rsi-menu-sep";
        const openInTrigger = doc.createElement("button");
        openInTrigger.type = "button";
        openInTrigger.className = "rsi-btn-ghost rsi-menu-submenu-trigger";
        openInTrigger.dataset.action = "session-open-in";
        openInTrigger.disabled = busy;
        openInTrigger.setAttribute("aria-haspopup", "menu");
        openInTrigger.setAttribute("aria-expanded", "false");
        const labelSpan = doc.createElement("span");
        labelSpan.textContent = t("openIn.menu");
        openInTrigger.append(icon(doc, "open-external"), labelSpan, icon(doc, "chevron-right"));
        const openApps = () => {
          const actions = openInCommands(localPath, () => dockToggles.hidePopover());
          (openInSubmenu ??= createContextMenu(doc)).open(openInTrigger, actions);
        };
        openInTrigger.onclick = openApps;
        openInTrigger.onkeydown = event => {
          if (event.key === "ArrowRight") {
            event.preventDefault();
            openApps();
          }
        };
        dockToggles.append(sep, openInTrigger);
      }
    }

    const sep2 = doc.createElement("hr");
    sep2.className = "rsi-menu-sep";
    const feedback = doc.createElement("button");
    feedback.type = "button";
    feedback.className = "rsi-btn-ghost";
    feedback.dataset.action = "session-feedback";
    feedback.textContent = t("composer.command.feedback");
    feedback.onclick = () => {
      dockToggles.hidePopover();
      openFeedback(root, controller, tools);
    };

    const services = doc.createElement("button");
    services.type = "button";
    services.dataset.action = "service-extensions";
    services.className = "rsi-btn-ghost";
    services.textContent = t("extensions.title");
    services.setAttribute("aria-haspopup", "dialog");
    services.onclick = () => {
      dockToggles.hidePopover();
      extensions?.close();
      let cancelled = false;
      let dialog: HTMLDialogElement | undefined;
      const handle = {
        close() {
          cancelled = true;
          dialog?.close();
        },
      };
      extensions = handle;
      void loadServiceExtensionsModule().then(({ openServiceExtensions }) => {
        if (cancelled || extensions !== handle) return;
        dialog = openServiceExtensions(shell, controller.mux, activeSessionId, () => {
          if (extensions === handle) extensions = undefined;
          if (controller.store.getSnapshot().activeSessionId === activeSessionId) {
            tools.focus();
          }
        });
      });
    };
    dockToggles.append(sep2, feedback, services);
  }

  const renderSubmission = () => {
    const busy = controller.store.getSnapshot().activeSessionRunning;
    const web = controller.preferences.store.getSnapshot().web;
    const primary = submitDelivery(web, busy, false);
    sendBtn.title = busy ? t(primary === "steer" ? "settings.steer" : "settings.queue") : t("composer.send");
    sendBtn.setAttribute("aria-label", sendBtn.title);
    alternateSend.textContent = t(primary === "steer" ? "composer.queue" : "composer.steer");
    alternateSend.title = t(primary === "steer" ? "settings.queue" : "settings.steer");
    alternateSend.setAttribute("aria-label", alternateSend.title);
    promptInput.enterKeyHint = web.submit_key === "enter" ? "send" : "enter";
    stopBtn.hidden = !busy;
    updateComposer();
  };
  const syncDesktop = () => {
    if (!bridge.isDesktop) return;
    const {version, desktop_tray, appearance} = controller.preferences.store.getSnapshot();
    if (version) bridge.syncPresentation(appearance.theme, desktop_tray === true, localeStore.getSnapshot(),
      key => controller.store.setState(s => ({...s, lastError:t(key)})));
  };
  syncDesktop();
  const unsubComposer = controller.preferences.store.subscribe(() => {
    const profile = controller.preferences.store.getSnapshot();
    const codingChanged = codingTools !== (profile.coding_tools !== false);
    if (codingChanged || cardsEnabled !== (profile.action_cards_enabled !== false)) {
      codingTools = profile.coding_tools !== false;
      cardsEnabled = profile.action_cards_enabled !== false;
      foldRevision++;
      if (!cardsEnabled) actionCards.reset();
      if (!codingTools && controller.store.getSnapshot().viewMode === "trajectory") {
        controller.store.setState(s => ({...s, viewMode:"chat"}));
      } else renderTranscript(false, false, true);
      if (codingChanged) {
        if (!codingTools) controller.clearCodingPresets();
        views?.refresh();
        preset.sync();
      }
    }
    syncLocale();
    syncDesktop();
    renderSubmission();
  });
  const unsubDisplay = controller.preferences.displayStore.subscribe(() => {
    foldRevision += 1;
    renderTranscript(false, false, true);
    sessionPanel.setFoldMode(controller.preferences.displayStore.getSnapshot().transcript_view);
    syncStatistics();
  });
  const renderComposerLabels = () => {
    renderHint();
    promptInput.ariaLabel = t("composer.input");
    addButton.title = t("composer.actions");
    addButton.setAttribute("aria-label", addButton.title);
    stopBtn.textContent = t("composer.cancel");
    renderSubmission();
  };

  const renderModelOptions = (open = modelMenu.matches(":popover-open")) => {
    if (!modelButton.parentNode) return;
    const state = controller.store.getSnapshot();
    const setupSnap = controller.setup.store.getSnapshot();
    const configuredModels = setupSnap.configuredModels;
    const effectiveSelection =
      state.sessionModelSelection ??
      (setupSnap.defaultModel
        ? {
            model: setupSnap.defaultModel,
            reasoning_effort: setupSnap.defaultReasoningEffort,
          }
        : null);
    const unavailable = state.sessionModelUnavailableReason;
    modelButton.classList.toggle("is-unavailable", unavailable !== null);
    const activeRouteKey = unavailable === null && effectiveSelection ? modelRouteKey(effectiveSelection.model) : "";
    const empty = configuredModels.length === 0;
    if (empty && unavailable === null && setupSnap.allowed) {
      if (modelMenu.matches(":popover-open")) modelMenu.hidePopover();
      modelButton.popoverTargetElement = null;
      modelButton.dataset.action = "configure-models";
      currentRoutableModel = undefined;
      showModelLabel(modelButton.title = t("composer.model.configure"));
      modelEffort.textContent = "";
      modelButton.removeAttribute("aria-label");
    } else {
      modelButton.popoverTargetElement = modelMenu;
      modelButton.dataset.action = "model-options";
      const selected = unavailable === null ? effectiveSelection?.model : null;
      const effortModel = selected ? configuredModels.find(route =>
        route.deployment === selected.deployment && route.model === selected.model) : undefined;
      currentRoutableModel = effortModel;
      const desc = selected ? controller.setup.cachedDescription(activeRouteKey) : undefined;
      const effort = selected && (effectiveSelection?.reasoning_effort ?? desc?.profile?.reasoning_efforts?.default);
      const caption = selected ? modelDisplayName(setupSnap.modelDisplayNames, selected) : t("composer.model.choose");
      const detail = effort ? " · " + effort : "";
      showModelLabel(caption, selected);
      modelEffort.textContent = detail;
      modelButton.setAttribute("aria-label", t("composer.model.label") + " · " + caption + detail);
      modelButton.title = (activeRouteKey || caption) + detail;
      if (effortModel && !desc) void controller.setup.describeModel(effortModel);
      if (!open) return;
      searchableModelPicker.update(configuredModels, effortModel ?? null, setupSnap.latestDescription, setupSnap.modelDisplayNames);
      modelActions.update({
        route: effortModel,
        routeLabel: caption,
        effortProfile: desc?.profile?.reasoning_efforts,
        effortValue: effectiveSelection?.reasoning_effort ?? null,
        statusText: unavailable ?? (empty ? t("composer.model.empty") : ""),
        canConfigure: empty && setupSnap.allowed,
      });
    }
  };

  modelMenu.addEventListener("beforetoggle", event => {
    if (event.newState === "open") {
      renderModelOptions(true);
      modelActions.open();
    } else {
      if (modelMenu.contains(doc.activeElement)) modelButton.focus();
      modelActions.hide();
      searchableModelPicker.close();
    }
  });

  modelMenu.addEventListener("toggle", event => {
    if (event.newState === "open" && modelMenu.dataset.pane === "model") searchableModelPicker.reveal();
  });

  function mountPicker(name: "conversation.input.model" | "conversation.input.permission") {
    const model = name === "conversation.input.model";
    const host = model ? modelHost : permissionHost;
    const button = model ? modelButton : permissionPresets.button;
    const menu = model ? modelMenu : permissionPresets.menu;
    host.className = "rsi-composer-picker";
    const focusOnRemoval = () => promptInput.focus();
    function mountFallback() {
      if (button.parentNode !== host) host.replaceChildren(button, menu);
      // A Session change will bind its new observations after the slot switch.
      if (observations?.target === slots.activeSessionId) {
        if (model) {
          teamMode.bind(observations);
          renderModelOptions();
        } else bindPermission();
      }
      return () => {
        if (menu.matches(":popover-open")) menu.hidePopover();
        const restore = (model ? teamMode : permissionPresets).confirmation?.contains(doc.activeElement);
        if (model) {
          teamMode.bind(undefined);
          captionSlot?.dispose();
          captionSlot = undefined;
          captionRoute = undefined;
        } else permissionPresets.bind(undefined);
        if (restore) focusOnRemoval();
      };
    }
    const outlet = composition.handles[name]?.mountOutlet(host, {
      mountFallback, focusOnRemoval,
      props: () => ({locked:!controller.store.getSnapshot().connected}),
    });
    if (!outlet) mountFallback();
    return () => {
      if (button.parentNode) return;
      if (host.contains(doc.activeElement)) focusOnRemoval();
      outlet?.update();
    };
  }

  const renderErrorBanner = () => {
    const {lastError, signInRequired} = controller.store.getSnapshot();
    const err = signInRequired ? t("status.signInRequired") : lastError;
    errorBanner.replaceChildren();
    if (!err) {
      errorBanner.hidden = true;
      return;
    }
    errorBanner.hidden = false;
    const msg = doc.createElement("span");
    msg.textContent = err;
    errorBanner.append(msg);
    if (signInRequired) {
      const reload = doc.createElement("button");
      reload.type = "button";
      reload.className = "rsi-btn-ghost";
      reload.textContent = t("browser.reload");
      reload.onclick = () => doc.defaultView?.location.reload();
      errorBanner.append(reload);
      return;
    }
    const dismissBtn = doc.createElement("button");
    dismissBtn.type = "button";
    dismissBtn.className = "rsi-btn-ghost";
    dismissBtn.textContent = t("status.dismissError");
    dismissBtn.addEventListener("click", () => controller.clearError());
    errorBanner.append(dismissBtn);
  };

  function iconButton(glyph: WorkbenchIcon, label: string, invoke?: () => void) {
    const button = doc.createElement("button");
    button.type = "button";
    button.title = label;
    button.setAttribute("aria-label", label);
    button.append(icon(doc, glyph));
    if (invoke) button.addEventListener("click", invoke);
    return button;
  }

  const messageAction = (glyph: WorkbenchIcon, label: string, invoke: () => void) => {
    const button = iconButton(glyph, label, invoke);
    button.className = "rsi-message-action";
    button.dataset.messageAction = glyph;
    return button;
  };

  type TranscriptRow = MessageRow & {
    inherited?: boolean;
    record?: ReturnType<typeof mountRecord>;
    recordToggle?: HTMLButtonElement;
    recordSummary?: { entry: ConversationEntry; locale: string; summary: string };
    outcome?: HTMLElement;
    hydrated?: boolean;
    showReasoning?: boolean;
    renderedLocale?: string;
  };
  const copyText = (text: string) => bridge.copyText(text);
  const actionCards = createActionCards(panes, controller, copyText, () => openPanel("plugins"), text => {
    const draft = controller.store.getSnapshot().draft;
    setDraft((draft.text ? draft.text + "\n\n" : "") + text);
    promptInput.focus();
  });

  const expandedOnEviction = new WeakSet<ConversationEntry>();
  const addRecordToggle = (row: TranscriptRow, entry: ConversationEntry, toggle?: HTMLButtonElement) => {
    if (entry.role === "tool") return;
    const article = row.record?.main ?? row.el;
    if (!toggle) {
      if (row.recordToggle) {
        toggle = row.recordToggle;
        toggle.setAttribute("aria-expanded", String(expandedOnEviction.delete(entry)));
      } else {
        toggle = doc.createElement("button");
        toggle.className = "rsi-record-toggle";
        toggle.type = "button";
        toggle.setAttribute("aria-expanded", String(expandedOnEviction.delete(entry)));
        toggle.addEventListener("click", function () {
          const expand = this.getAttribute("aria-expanded") !== "true";
          this.setAttribute("aria-expanded", String(expand));
          if (expand) {
            row.record?.expand();
            syncReasoning(row, true);
            (row.inherited ? inheritedHistory?.rows : durableRows)?.observeRowResize(row.el);
          }
          if (expand && !row.hydrated) buildOrUpdateArticle(row, row.entry, "trajectory");
          if (row.entry.files) durableRows.messages?.updateImages(row);
        });
        const badge = doc.createElement("span");
        const glyph = doc.createElement("span");
        glyph.className = "rsi-record-role-icon";
        glyph.setAttribute("aria-hidden", "true");
        const text = doc.createElement("span");
        text.className = "rsi-record-role-label";
        badge.append(glyph, text);
        toggle.append(badge, doc.createElement("span"));
        row.recordToggle = toggle;
      }
    }
    const localeKey = row.renderedLocale ?? localeStore.getSnapshot();
    let summary: string;
    if (row.recordSummary?.entry === entry && row.recordSummary.locale === localeKey) {
      summary = row.recordSummary.summary;
    } else {
      const limit = 240;
      let prefix: string;
      let continued: boolean;
      if (entry.imported && entry.isError) {
        prefix = t(`history.${entry.imported}`);
        continued = false;
      } else if (entry.role === "user") {
        if (row.hydrated && row.userContent) {
          // The mask renderer keeps the literal prefix before the first credential in a text node.
          const first = article.querySelector(".rsi-entry-body")?.firstChild;
          prefix = first instanceof Text ? first.substringData(0, limit) : "";
          continued = first instanceof Text ? !!first.nextSibling || first.length > limit : !!first;
        } else {
          ({ prefix, continued } = userTextRenderer.prefix(entry.text, limit));
        }
      } else if (!entry.text) {
        let source: string;
        if (entry.notice?.kind === "system_prompt") {
          source = t("trajectory.initialSystemPrompt");
        } else if (entry.notice?.kind === "context") {
          const cwd = entry.notice.source === "runtime_context" ? sessionCwd(controller.store.getSnapshot()) : undefined;
          if (cwd) {
            source = `<system-reminder> The following information describes your current session: Current working directory: "${cwd}"`;
          } else {
            const key = "trajectory.context." + entry.notice.source;
            const mapped = t(key);
            source = mapped !== key ? mapped : noticeLabel(entry);
          }
        } else {
          source = entry.notice ? noticeLabel(entry) : (entry.reasoning || "");
        }
        prefix = source.slice(0, limit);
        continued = source.length > limit;
      } else if (row.hydrated && !row.needsMarkdown && row.bodyEl?.firstChild) {
        const source = renderedMarkdownPrefix(row.bodyEl, limit + 1);
        prefix = source.slice(0, limit);
        continued = source.length > limit;
      } else if (!/[`*_[\]#|\\]/.test(entry.text) && !/^\s*(?:-\s|>)/m.test(entry.text)) {
        prefix = entry.text.slice(0, limit);
        continued = entry.text.length > limit;
      } else {
        renderSafeMarkdown(markdownPrefixScratch, entry.text.slice(0, 1024));
        const source = renderedMarkdownPrefix(markdownPrefixScratch, limit + 1);
        markdownPrefixScratch.replaceChildren();
        prefix = source.slice(0, limit);
        continued = source.length > limit;
      }
      summary = prefix.replace(/[\uD800-\uDBFF]$/u, "").replace(/\s+/gu, " ").trim() + (continued ? "…" : "");
      row.recordSummary = { entry, locale: localeKey, summary };
    }
    const roleKind = entry.notice?.kind === "context" ? "context" : entry.role;
    const role = t("trajectory." + roleKind);
    const badge = toggle.firstElementChild as HTMLElement;
    const glyph = badge.firstElementChild as HTMLElement | null;
    const labelEl = badge.lastElementChild as HTMLElement | null;
    const glyphName = roleKind === "user" ? "role-user" : roleKind === "context" ? "role-info"
      : roleKind === "assistant" ? "role-sparkle" : "settings";
    if (glyph && glyph.dataset.iconName !== glyphName) {
      glyph.dataset.iconName = glyphName;
      glyph.replaceChildren(icon(doc, glyphName));
    }
    const labelText = entry.imported ? `${role} · ${t("history.imported")}` : role;
    if (labelEl && labelEl.textContent !== labelText) labelEl.textContent = labelText;
    if (toggle.lastElementChild!.textContent !== summary) toggle.lastElementChild!.textContent = summary;
    article.prepend(toggle);
  };

  function removeReasoning(row: TranscriptRow) {
    row.el.removeAttribute("data-reasoning");
    row.reasoning?.release();
    row.reasoning?.details.remove();
    row.reasoning = undefined;
  }

  function syncReasoning(row: TranscriptRow, show: boolean) {
    row.showReasoning = show;
    const text = row.entry.reasoning;
    if (!show || !text || !/\S/.test(text)) {
      removeReasoning(row);
      return;
    }
    if (!row.reasoning) row.el.dataset.reasoning = "";
    const {details, update} = row.reasoning ??= reasoningBlock(
      row, slots, composition.handles["conversation.chat.reasoning.body"], copyText);
    const host = row.record?.main ?? row.el;
    if (details.parentNode !== host) host.insertBefore(details, row.bodyEl!);
    update();
  }

  function createMessageBody(row: TranscriptRow) {
    const body = doc.createElement("div");
    body.className = "rsi-entry-body";
    body.dataset.textInteractionSource = "true";
    row.bodyEl = body;
    row.needsMarkdown = false;
    (row.record?.main ?? row.el).append(body);
    return body;
  }

  function renderUser(row: MessageRow, factory: boolean) {
    const body = row.bodyEl!;
    const {entry} = row;
    const focused = row.userContent && body.contains(doc.activeElement);
    if (row.userContent === "native") userTextRenderer.conceal(body);
    else releaseUser(row);
    row.restoreMasks = undefined;
    if (body.firstChild) body.replaceChildren();
    if (factory) {
      const host = doc.createElement("div");
      body.append(host);
      row.userContent = slots.mountFactory("conversation.chat.user.content", host,
        {text:entry.text, interactive:true}, {
          instanceId:"user:" + entry.id,
          focusOnRemoval:() => focusCopy(row),
        });
    } else {
      row.userContent = "native";
      if (row.renderedMode === "trajectory") return userTextRenderer.render(body, entry.text);
      renderUserContent(body, entry.text, userTextRenderer.render);
    }
    if (focused) focusCopy(row);
  }

  const markdownFiles = {
    get root() { return controller.store.getSnapshot().activeWorkspace?.path; },
    open(path: string, line?: number) {
      openPresentedFile({path:workspacePathHex(path), name:path.slice(path.lastIndexOf("/") + 1), line});
    },
  };

  function renderAssistant(row: MessageRow) {
    const source = row.displayText ?? row.entry.text;
    const body = row.bodyEl!;
    row.needsMarkdown = false;
    if (row.entry.streaming && row.renderedMode === "chat") {
      row.stream = streamMarkdown(body, copyText, markdownFiles);
      row.stream(source, row.entry.textCursor);
    } else if (row.closing && source.includes("`")) {
      const mentions = fileMentions(row.closing.files, row.closing.edits, markdownFiles.root);
      renderSafeMarkdown(body, source, copyText, {...markdownFiles, mentions});
    } else renderSafeMarkdown(body, source, copyText, markdownFiles);
  }

  const buildOrUpdateArticle = (
    row: TranscriptRow,
    entry: ConversationEntry,
    viewMode: "chat" | "trajectory",
    localeChanged = false,
    showReasoning = false,
    displayText?: string,
  ) => {
    const previous = row.entry;
    if (previous.role === "user") {
      releaseGallery(row);
      releaseUser(row);
      row.userContent = undefined;
      row.restoreMasks = undefined;
      userTextRenderer.conceal(row.el);
    }
    const previousActions = row.actions;
    const previousText = row.displayText ?? previous.text;
    const nextText = displayText ?? entry.text;
    row.actions = undefined;
    row.displayText = displayText;
    row.entry = entry;
    if (localeChanged) removeReasoning(row);
    row.renderedMode = viewMode;
    row.renderedLocale = localeStore.getSnapshot();
    const chatReply = viewMode === "chat" && entry.role === "assistant" && !entry.previewOnly;
    const streaming = chatReply && entry.streaming;
    if (chatReply) row.el.toggleAttribute("data-empty-reply", !nextText && !entry.files?.length && !entry.historicalSurface);
    let streamedBody: HTMLElement | undefined;
    if (previous.streaming && row.bodyEl && chatReply && !localeChanged && previous.turnId === entry.turnId) {
      const effectiveCursor =
        entry.textCursor ??
        (!streaming &&
        previous.textCursor &&
        nextText.length > previousText.length &&
        nextText.startsWith(previousText)
          ? {
              ...previous.textCursor,
              appendSeq: previous.textCursor.appendSeq + 1,
              appendedFrom: previousText.length,
            }
          : undefined);
      row.stream?.(nextText, effectiveCursor);
      if (streaming) {
        if (previous.reasoning !== entry.reasoning) syncReasoning(row, showReasoning);
        return;
      }
      const settled = nextText;
      if (settled.includes("$") || settled.includes("[^") || /^(?:`{3,}|~{3,})(?:math|tex|latex)\s*$/im.test(settled)) {
        row.stream?.fences?.reset();
        renderSafeMarkdown(row.bodyEl, settled, copyText, markdownFiles);
      }
      previousActions?.remove();
      streamedBody = row.bodyEl;
    } else if (
      !previous.streaming &&
      !streaming &&
      previous.role === "assistant" &&
      row.bodyEl &&
      !row.needsMarkdown &&
      chatReply &&
      !localeChanged &&
      previousText === nextText &&
      previous.reasoning === entry.reasoning &&
      !previous.imported &&
      !entry.imported &&
      !previous.isError &&
      !entry.isError &&
      !previous.notice &&
      !entry.notice &&
      !previous.previewOnly
    ) {
      previousActions?.remove();
      streamedBody = row.bodyEl;
    }
    const article = row.record?.main ?? row.el;
    row.el.className = `rsi-entry rsi-entry-${entry.role}`;
    row.el.dataset.entryId = entry.id;
    if (!streaming && entry.text.length >= 16_384) {
      row.el.dataset.heavyEntry = "true";
    } else if (row.el.dataset.heavyEntry) {
      delete row.el.dataset.heavyEntry;
    }
    if (entry.turnId) {
      row.el.dataset.turnId = entry.turnId;
    } else {
      delete row.el.dataset.turnId;
    }

    if (streaming) {
      row.hydrated = true;
      article.replaceChildren();
      createMessageBody(row);
      row.needsMarkdown = true;
      syncReasoning(row, showReasoning);
      return;
    }
    row.stream = undefined;
    const record = article.firstElementChild;
    const toggle = record instanceof HTMLButtonElement && record.className === "rsi-record-toggle" ? record : undefined;
    if (viewMode === "trajectory" && entry.role !== "tool" && !entry.streaming &&
        !(toggle ? toggle.getAttribute("aria-expanded") === "true" : expandedOnEviction.has(entry))) {
      const toggleFocused = toggle !== undefined && toggle === doc.activeElement;
      addRecordToggle(row, entry, toggle);
      const recordToggle = row.recordToggle ?? toggle;
      row.hydrated = false;
      removeReasoning(row);
      row.bodyEl = undefined;
      if (recordToggle) article.replaceChildren(recordToggle);
      else article.replaceChildren();
      if (toggleFocused && recordToggle?.isConnected) recordToggle.focus({ preventScroll: true });
      return;
    }

    row.hydrated = true;
    const toolWasOpen = row.tool?.element.open ?? false;
    const toolSummaryFocused = !!row.tool && row.tool.element.firstElementChild === doc.activeElement;
    row.tool?.setMounted(false);
    const focusedAction = article.contains(doc.activeElement)
      ? (doc.activeElement as HTMLElement).dataset.messageAction : undefined;
    const toggleFocused = toggle !== undefined && toggle === doc.activeElement;
    if (!streamedBody) article.replaceChildren();

    if (entry.imported === "question" && viewMode === "chat") {
      const label = doc.createElement("small");
      label.className = "rsi-imported-source";
      label.textContent = t("history.imported");
      article.append(label);
    }
    const body = streamedBody ?? createMessageBody(row);
    syncReasoning(row, showReasoning);
    if (entry.role === "user") {
      if (viewMode === "trajectory") renderUser(row, false);
      const actions = doc.createElement("div");
      actions.className = "rsi-entry-actions";
      clocks.append(actions, entry.timestampMs);
      actions.append(copyButton(doc, "message", () => entry.text, copyText));
      row.actions = actions;
      article.append(actions);
    } else if (entry.role === "tool") {
      const openSubagent = !row.inherited
        ? (sessionId: string, label: string) => {
            const parentId = controller.store.getSnapshot().activeSessionId;
            if (!parentId) return;
            const siblings = panelDetails?.subagents?.byParent.get(parentId);
            const matched = siblings?.find(item => item.sessionId === sessionId);
            sideChat.open(parentId, matched ?? sessionId, matched?.taskName || label, panelDetails?.subagents?.byParent);
          }
        : undefined;
      const readIntent = !row.inherited && entry.intentSeq !== undefined
        ? async (signal: AbortSignal) => {
            const fact = await controller.recordedFact(entry.intentSeq!, signal);
            if (fact.type !== "tool_intent" || fact.effect_id !== entry.effectId ||
                !fact.arguments || typeof fact.arguments !== "object") return;
            return fact.arguments as Record<string,unknown>;
          }
        : undefined;
      const inspectTool = !row.inherited && entry.factSeq !== undefined
        ? () => {
            controller.store.setState(s => ({ ...s, viewMode: "trajectory" }));
            revealRecord({ entry, inherited: !!row.inherited }, true);
          }
        : undefined;
      const liveTarget = entry.toolPhase === "running" && !row.inherited && controller.store.getSnapshot().activeSessionId;
      const toolArgs = [doc, entry, {
        owner: composition.handles["tool.call.toolview"],
        files: row.inherited || !codingTools ? undefined : markdownFiles,
        imageView: composition.handles["tool.call.images"],
        baseline: entry.toolName === "todo_write" && !row.inherited
          ? () => previousTodos(entry, controller.store.getSnapshot()) : undefined,
        onOpenSubagent: openSubagent,
        getCwd: () => sessionCwd(controller.store.getSnapshot()),
        readIntent, onInspect: inspectTool, sourceTitle:displayText,
        live: liveTarget ? {mux:controller.mux, target:liveTarget} : undefined,
      }] as const;
      if (toolOutputModCache) {
        row.tool = toolOutputModCache.createToolDisclosure(...toolArgs);
      } else {
        const placeholder = doc.createElement("details");
        placeholder.className = "rsi-tool-result";
        const placeholderSummary = doc.createElement("summary");
        placeholderSummary.textContent = entry.toolName ?? t("tool.result");
        placeholder.append(placeholderSummary);
        let pendingMounted = false;
        let resolvedTool: ReturnType<typeof createToolDisclosure> | undefined;
        const proxy: ReturnType<typeof createToolDisclosure> = {
          get element() { return resolvedTool ? resolvedTool.element : placeholder; },
          setMounted(value: boolean) {
            pendingMounted = value;
            resolvedTool?.setMounted(value);
          },
        };
        row.tool = proxy;
        void loadToolOutputModule().then(mod => {
          if (workbenchDisposed || row.tool !== proxy) return;
          const hadFocus = placeholderSummary === doc.activeElement;
          resolvedTool = mod.createToolDisclosure(...toolArgs);
          resolvedTool.element.open = placeholder.open;
          placeholder.replaceWith(resolvedTool.element);
          row.tool = resolvedTool;
          resolvedTool.setMounted(pendingMounted);
          if (hadFocus) resolvedTool.element.querySelector("summary")?.focus({ preventScroll: true });
        });
      }
      row.tool.element.open = toolWasOpen || expandedOnEviction.delete(entry);
      const task = !row.inherited && entry.toolName==="schedule_create" && createdTask(entry);
      if (task) {
        const session=controller.store.getSnapshot().activeSessionId;
        if (session) body.append(scheduleCard(doc,task,id=>openPanel("schedules",{id,session})));
      }
      body.append(row.tool.element);
      if (toolSummaryFocused) row.tool.element.querySelector("summary")?.focus({ preventScroll: true });
    } else if (entry.imported && entry.isError) {
      body.textContent = t(`history.${entry.imported}`);
    } else if (!streamedBody) {
      if (entry.role === "assistant" && viewMode === "chat") row.needsMarkdown = true;
      else renderSafeMarkdown(body, displayText ?? entry.text, copyText);
    }

    if (entry.notice) renderNotice(article, entry, row.inherited ? undefined : openHistoryDocument);
    if (entry.previewOnly) {
      const note = doc.createElement("small");
      note.textContent = t("history.truncated");
      article.append(note);
    }
    if (entry.role === "tool" && entry.historicalSurface) {
      const hs = entry.historicalSurface;
      if (sessionSurfacesModCache) {
        article.appendChild(sessionSurfacesModCache.renderHistoricalSurfaceEntry(doc, hs));
      } else {
        const holder = doc.createElement("div");
        article.appendChild(holder);
        void loadSessionSurfacesModule().then(mod => {
          if (!workbenchDisposed && holder.isConnected) {
            holder.replaceWith(mod.renderHistoricalSurfaceEntry(doc, hs));
          }
        });
      }
    }

    if (entry.role === "assistant" && !entry.streaming && !(entry.imported && entry.isError)) {
      const actions = doc.createElement("div");
      actions.className = "rsi-entry-actions";
      actions.append(copyButton(doc, "message", () => entry.text, copyText));
      if (!entry.imported && entry.factSeq && controller.store.getSnapshot().activeSessionId) {
        for (const [rating, glyph, label] of [
          ["positive", "thumb-up", "feedback.helpful"],
          ["negative", "thumb-down", "feedback.unhelpful"],
        ] as const) {
          const selected = entry.rating === rating;
          const button = messageAction(glyph, t(label), () => openFeedback(root, controller, article, {entry,rating}));
          button.setAttribute("aria-pressed", String(selected));
          actions.append(button);
        }
      }

      const turnId = entry.turnId;
      if (turnId && !entry.imported) {
        const forkBtn = messageAction("fork", t("view.fork"), () => void controller.forkThroughTurn(turnId));
        forkBtn.dataset.action = "fork-turn";
        actions.appendChild(forkBtn);
      }

      row.actions = actions;
      article.appendChild(actions);
    }
    if (row.actions && !entry.streaming) {
      if (codingTools) {
        const inspect = messageAction("list",t("trajectory.jump"),() => {
          controller.store.setState(s => ({...s,viewMode:"trajectory"}));
          revealRecord({entry, inherited:!!row.inherited},true);
        });
        inspect.dataset.action = "inspect-trajectory";
        row.actions.append(inspect);
      }
      if (entry.role === "assistant") clocks.append(row.actions, entry.timestampMs);
    }
    if (viewMode === "trajectory") addRecordToggle(row, entry, toggle);
    if (toggleFocused && toggle?.isConnected) toggle.focus({ preventScroll: true });
    if (focusedAction) {
      article.querySelector<HTMLElement>(`[data-message-action="${CSS.escape(focusedAction)}"]`)?.focus({ preventScroll: true });
    }

  };

  const currentFoldingPolicy = (): FoldingPolicy => {
    const pref = controller.preferences.displayStore.getSnapshot();
    return {
      viewMode: pref.transcript_view,
      collapseTiming: pref.collapse_timing,
      foldedReplies: pref.folded_replies,
    };
  };

  type TranscriptItem = FoldedChatItem | ConversationEntry;
  const makeTranscriptRows = (history: "current" | "inherited") => {
    const ownHistory = history === "current";
    const root = doc.createElement("div");
    root.className = "rsi-transcript-rows";
    root.addEventListener("click", event => {
      if (event.target instanceof Element) {
        const article = event.target.closest<HTMLElement>("article.rsi-entry");
        if (article) virtualList.observeElement(article);
      }
    }, { passive: true });
    const MAX_RETAINED_ROWS = 96;
    const reconciledEntries = new Map<string, TranscriptRow>();
    const clearRows = () => {
      userTextRenderer.conceal(root);
      messages?.clearTurns();
      for (const row of reconciledEntries.values()) {
        row.record?.remove();
        releaseMessage(row);
      }
      reconciledEntries.clear();
    };
    let previous: EntryList | undefined;
    let liveSource: ConversationEntry[] | undefined;
    let replies: Extract<FoldedChatItem, {kind:"entry"}>[] = [];
    let previousFoldRev = -1;
    let previousCoding = codingTools;
    let historyItems: readonly TranscriptItem[] = [];
    let activeLocale = localeStore.getSnapshot();
    let activeQuery: RegExp | undefined;
    let filtering = false;
    let lastRunning = false;
    const changePreview = ownHistory ? createPanelDetails(doc,"changes") : undefined;
    const tails = new WeakMap<HTMLElement, {plan?: HTMLElement; edits?: HTMLElement; tail: TurnTail; session: string | null; locale: LocaleCode; schedules?:HTMLElement; deliveries?: PresentedFilesView}>();

    function renderTurnTail(actions: HTMLElement, tail?: TurnTail) {
      const previous = tails.get(actions);
      if (!tail && !previous) return;
      const state = controller.store.getSnapshot();
      const session = state.activeSessionId;
      const old = previous?.tail;
      const sameTurn = tail && previous && previous.session === session && previous.locale === activeLocale
        && old?.turnId === tail.turnId && old.turnNumber === tail.turnNumber;
      let edits = previous?.edits;
      if (ownHistory && (!sameTurn || old?.edits !== tail?.edits)) {
        edits?.remove();
        edits = tail?.edits && changedFilesCard(doc, tail.turnId, tail.edits, markdownFiles.root,
          markdownFiles.open, path => openComparison(tail.turnId, path), controller.store.getSnapshot,
          changePreview, (turn,path,signal)=>controller.previewWorkspaceChange(turn,path,signal));
        if (edits) actions.before(edits);
      } else if (edits && !actions.isConnected) showComparisonCounts(edits, state);
      let plan = previous?.plan;
      if (ownHistory && (!sameTurn || old?.plan?.seq !== tail?.plan?.seq)) {
        plan?.remove();
        plan = tail?.plan && planCard(doc, tail.plan, openHistoryDocument);
        if (plan) actions.before(plan);
      }
      let schedules=previous?.schedules;
      if (ownHistory && (!sameTurn || old?.schedules!==tail?.schedules)) {
        schedules?.remove();
        schedules=undefined;
        if (tail?.schedules && session) {
          schedules=doc.createElement("div");
          schedules.className="rsi-turn-schedules";
          for (const task of tail.schedules) {
            schedules.append(scheduleCard(doc,task,id=>openPanel("schedules",{id,session})));
          }
          actions.before(schedules);
        }
      }
      const files = tail?.files;
      let deliveries = previous?.deliveries;
      const sameFiles = sameTurn && (files === old?.files || (files && old?.files && files.length === old.files.length
        && files.every((file, i) => file.path === old.files![i]!.path && file.description === old.files![i]!.description)));
      if (!sameFiles) {
        deliveries?.region.remove();
        deliveries = undefined;
        if (files) {
          const current = () => session && session === controller.store.getSnapshot().activeSessionId;
          deliveries = renderPresentedFiles(doc, files, localLauncher,
            () => current() ? controller.localSessionWorkspace : undefined,
            (path, name) => { if (current()) openPresentedFile({path, name}); },
          );
          actions.before(deliveries.region);
        }
      } else if (deliveries && !actions.isConnected) {
        localLauncher.refresh(deliveries.region);
      }
      if (sameTurn && old.tokens === tail.tokens && old.compare === tail.compare) {
        if (tail.compare && !actions.isConnected) updateTurnComparison(actions.querySelector(".rsi-turn-changes")!, state);
        if (old !== tail) previous.tail = tail;
        previous.schedules = schedules;
        previous.deliveries = deliveries;
        previous.plan = plan;
        previous.edits = edits;
        return deliveries;
      }
      if (old?.tokens) {
        const usage = actions.querySelector<HTMLButtonElement>('[data-action="turn-usage"]')!;
        usage.remove();
        statistics.release(usage, transcript);
      }
      if (old?.compare) actions.querySelector(".rsi-turn-changes")!.remove();
      if (!tail) {
        tails.delete(actions);
        return;
      }
      const clock = actions.querySelector("time");
      if (tail.tokens) actions.insertBefore(statistics.turnButton(tail.tokens, tail.turnNumber), clock);
      if (tail.compare) {
        const button = messageAction("file-diff", t("review.turnFiles", {turn:tail.turnNumber}), () => openComparison(tail.turnId));
        button.classList.add("rsi-turn-changes");
        button.dataset.turnId = tail.turnId;
        button.append(doc.createElement("span"));
        actions.insertBefore(button, clock);
        updateTurnComparison(button, state);
      }
      tails.set(actions, {tail, session, locale:activeLocale, deliveries, plan, edits,schedules});
      return deliveries;
    }

    let lastTurns: readonly AssembledTurn[] = [];
    let lastUser: ConversationEntry | undefined;
    let lastAnswer: ConversationEntry | null | undefined;
    const messages = ownHistory ? createMessageSlots(slots, composition.handles, reconciledEntries, {
      transcript,
      renderUser,
      renderAssistant,
      conceal:userTextRenderer.conceal,
      openImage: imageLightbox.open,
      renderImages(row, owner) {
        const images: {name:string; src:string}[] = [];
        for (const file of row.entry.files!) {
          const src = controller.getAttachmentPreviewUrl(file.id);
          if (src) images.push({name:file.name, src});
        }
        if (!images.length) return;
        const gallery = doc.createElement("div");
        gallery.className = "rsi-message-images";
        gallery.dataset.slot = owner.name;
        row.bodyEl!.before(gallery);
        const props = (valid: () => boolean) => ({
          images, align:"end",
          openImage(index:number) {
            const image = images[index];
            if (image && valid()) imageLightbox.open(image.src, image.name);
          },
        });
        row.gallery = owner.mountOutlet(gallery, {
          props,
          mountFallback:host => slots.mountFactory("conversation.images.content", host, props,
            {focusOnRemoval:() => focusCopy(row)}),
          onSelection:(_, focused) => { if (focused) focusCopy(row); },
        });
      },
      finalReply(entry, turnNumber) {
        const turn = lastTurns[turnNumber - 1]!;
        return entry === turn.finalAssistantEntry && !turn.isStreaming
          && !(lastRunning && turnNumber === lastTurns.length);
      },
      refreshTurns() {
        previousFoldRev = -1;
        if (displayedChat && !flowSource) renderTranscript(false, false, true);
      },
      openFile(path) {
        openPresentedFile({path:workspacePathHex(path), name:path.slice(path.lastIndexOf("/") + 1)});
      },
    }) : undefined;

    let lastAssembledEntries: EntryList | undefined;
    let lastAssembledCoding: boolean | undefined;
    let lastAssembledCards: boolean | undefined;

    const projectItems = (
      entries: EntryList,
      mode: "chat" | "trajectory",
    ): readonly TranscriptItem[] => {
      const policy = currentFoldingPolicy();
      root.classList.toggle("rsi-compact-work", mode === "chat" && policy.viewMode === "compact");
      if (mode === "trajectory") {
        if (!trajectory) return [];
        return trajectory.project(flatEntries(entries), !ownHistory, lastRunning, activeQuery);
      }
      const previousTurns = lastTurns;
      const includeCards = ownHistory && cardsEnabled;
      if (
        lastAssembledEntries !== entries ||
        lastAssembledCoding !== codingTools ||
        lastAssembledCards !== includeCards
      ) {
        lastTurns = assembleConversationTurns(entries, previous, codingTools, includeCards);
        const exchange = lastTurns.findLast(turn => turn.interleaved || turn.userEntries.length);
        lastUser = exchange?.interleaved ? exchange.body.findLast(entry => entry.role === "user") : exchange?.userEntries.at(-1);
        lastAnswer = lastTurns.findLast(turn => turn.finalAssistantEntry)?.finalAssistantEntry;
        lastAssembledEntries = entries;
        lastAssembledCoding = codingTools;
        lastAssembledCards = includeCards;
      }
      const detailed = ownHistory && controller.preferences.displayStore.getSnapshot().performance_usage === "detailed";
      const focused = doc.activeElement?.closest<HTMLElement>(".rsi-reasoning");
      if (focused && root.contains(focused)) {
        const reply = reconciledEntries.get(focused.parentElement!.dataset.entryId!)?.entry;
        const turn = reply && lastTurns.findLast(item => item.turnId === reply.turnId);
        if (reply && turn) {
          manualDisclosures.set(turn.turnKey, true);
          const step = focusedStep(turn,reply);
          if (step) manualDisclosures.set(step,true);
        }
      }
      return projectFoldedChatItems(lastTurns, policy, manualDisclosures, {
        previous:previousTurns, lastTurnRunning:lastRunning,
        usageVersion:detailed ? controller.usageVersion : undefined,
        turnUsage:detailed ? turn => controller.turnUsage(turn) : undefined,
        canOfferAction:ownHistory ? turn => controller.canOfferAction(turn) : undefined,
        turnControls:messages?.hasTurnControls(),
      });
    };

    const renderTurnFoldEl = workDisclosures(doc, manualDisclosures, () => {
      foldRevision += 1;
      renderTranscript(false, false, true);
    }, id => ownHistory ? controller.turnResult(id) : undefined, ownHistory ? entry => {
      controller.store.setState(s => ({...s,viewMode:"trajectory"}));
      revealRecord({entry,inherited:false}, true);
    } : undefined);

    const virtualList = createVirtualList<TranscriptItem, "chat" | "trajectory">({
      doc,
      scrollPort: scrollBody,
      insetBottom: () => composerHeight,
      host: root,
      getKey: item => "kind" in item ? item.key : item.id,
      estimateHeight: (item, mode) => {
        if (mode === "trajectory" || !("kind" in item)) return 30;
        if (item.kind === "action-card") return 150;
        if (item.kind === "turn-trigger") return 48;
        if (item.kind === "turn-tail") return item.tail.files || item.tail.schedules ? 100 : 32;
        if (item.kind === "tool-fold") return 34;
        if (item.kind === "turn-fold" || item.kind === "step-fold") return item.reasoningPreview && !item.expanded ? 56 : 36;
        return item.entry.role === "user"
          ? 84
          : Math.min(480, 96 + Math.floor(item.entry.text.length / 4)) + (item.tail?.files ? 72 : 0);
      },
      threshold: mode => (mode === "trajectory" ? 32 : 160),
      getGap: mode => (mode === "trajectory" ? 0 : 4),
      overscanPx: mode => (mode === "trajectory" ? 24 : 600),
      shouldObserveResize: (el, mode) =>
        mode === "chat" ||
        el.dataset.recordRole === "tool" ||
        el.querySelector('.rsi-record-toggle[aria-expanded="true"], details[open]') !== null,
      getFocusTarget: el =>
        el.querySelector<HTMLElement>(".rsi-record-toggle, .rsi-turn-fold-toggle, .rsi-tool-result > summary") ?? el,
      onUnmountItem: (_key, el) => {
        statistics.release(el, transcript);
        messages?.releaseTurn(el);
        if (el.dataset.actionCard) actionCards.unmount(el);
        if (el.dataset.entryId) {
          const row = reconciledEntries.get(el.dataset.entryId);
          if (row) {
            if (row.entry.role === "user") row.restoreMasks = userTextRenderer.conceal(el, filtering);
            releaseMessage(row);
          }
        }
        if (reconciledEntries.size <= MAX_RETAINED_ROWS) return;
        for (const [k, r] of reconciledEntries) {
          if (!r.el.parentNode) {
            const contentHost = r.record?.main ?? r.el;
            if (r.tool?.element.open || contentHost.firstElementChild?.getAttribute("aria-expanded") === "true") {
              expandedOnEviction.add(r.entry);
            }
            r.record?.remove();
            reconciledEntries.delete(k);
            if (reconciledEntries.size <= MAX_RETAINED_ROWS) break;
          }
        }
      },
      renderItem: (source, existingEl, mode) => {
        const projected = "kind" in source;
        if (projected) {
          if (source.kind === "action-card") return actionCards.render(source.card, existingEl);
          if (source.kind === "turn-trigger") return renderTurnTrigger(doc, source.entry, existingEl);
          if (source.kind === "turn-tail") {
            const row = existingEl ?? doc.createElement("div");
            if (!existingEl) {
              const actions = doc.createElement("div");
              actions.className = "rsi-entry-actions";
              row.append(actions);
            }
            const actions = row.lastElementChild as HTMLElement;
            const files = renderTurnTail(actions, source.tail);
            messages?.renderTurn(row, actions, source.tail, files);
            return row;
          }
          if (source.kind === "turn-fold" || source.kind === "step-fold" || source.kind === "tool-fold") {
            return renderTurnFoldEl(source, existingEl);
          }
        }
        const entry = projected ? source.entry : source;
        const item = projected ? source : undefined;
        const turnNumber = item?.turnNumber ?? 0;
        const showReasoning = item?.showReasoning ?? true;
        const displayText = item?.programSource && ownHistory && entry.intentSeq && !entry.toolPhase
          ? t("tool.sourceResult") : item?.displayText;
        let existing = reconciledEntries.get(entry.id);
        if (!existing && mode === "chat" && entry.role === "assistant" && !entry.streaming && entry.turnId) {
          for (const [k, candidate] of reconciledEntries) {
            if (candidate.entry.role === "assistant" && candidate.entry.streaming && candidate.entry.turnId === entry.turnId && !candidate.el.parentNode) {
              reconciledEntries.delete(k);
              reconciledEntries.set(entry.id, candidate);
              existing = candidate;
              break;
            }
          }
        }
        const row: TranscriptRow = existing ?? {el:doc.createElement("article"), entry, inherited:!ownHistory};
        const el = row.el;
        const info = mode === "trajectory" ? trajectory!.row(entry,!ownHistory) : undefined;
        if (row.record) {
          if (row.entry !== entry || row.renderedLocale !== activeLocale) {
            row.record.detach();
            row.record = undefined;
          } else if (mode !== "trajectory") {
            row.record.detach();
          }
        }
        if (existing) {
          if (!existingEl) {
            reconciledEntries.delete(entry.id);
            reconciledEntries.set(entry.id, existing);
          }
          const rowLocaleChanged = existing.renderedLocale !== activeLocale;
          const rowModeChanged = existing.renderedMode !== mode;
          const needsHydrate = mode === "chat" && !existing.hydrated;
          if (
            existing.entry !== entry ||
            existing.displayText !== displayText ||
            rowLocaleChanged ||
            needsHydrate ||
            (rowModeChanged && (entry.reasoning || entry.streaming))
          ) {
            buildOrUpdateArticle(
              existing,
              entry,
              mode,
              rowLocaleChanged,
              showReasoning,
              displayText,
            );
          } else if (entry.reasoning && existing.showReasoning !== showReasoning) {
            syncReasoning(existing, showReasoning);
          } else if (
            rowModeChanged &&
            mode === "trajectory" &&
            !(row.record?.main ?? el).firstElementChild?.classList.contains("rsi-record-toggle")
          ) {
            addRecordToggle(existing, entry);
          }
          existing.renderedMode = mode;
        } else {
          buildOrUpdateArticle(row, entry, mode, false, showReasoning, displayText);
          reconciledEntries.set(entry.id, row);
        }
        const outcome = item?.outcome && entry.turnId && ownHistory
          ? turnOutcome(controller.turnResult(entry.turnId)) : undefined;
        if (outcome) {
          const status = row.outcome ??= doc.createElement("div");
          if (status.textContent !== outcome) {
            status.className = "rsi-turn-outcome";
            status.setAttribute("role", "status");
            status.textContent = outcome;
          }
          if (!status.parentNode) {
            if (item?.outcome === "after") el.append(status);
            else el.prepend(status);
          }
        } else if (row.outcome) {
          row.outcome.remove();
          row.outcome = undefined;
        }
        if (row.turnNumber !== turnNumber) {
          row.turnNumber = turnNumber;
          if (turnNumber) el.dataset.turnNumber = String(turnNumber);
          else delete el.dataset.turnNumber;
        }
        if (mode === "chat" && (entry.role === "user" || entry.role === "assistant")) {
          const latest = entry.role === "user" ? lastUser : lastAnswer;
          const hover = turnNumber > 0 && (!ownHistory || entry !== latest);
          if (hover && !el.dataset.actionsReveal) el.dataset.actionsReveal = "hover";
          else if (!hover && el.dataset.actionsReveal) delete el.dataset.actionsReveal;
        }
        if (mode === "chat" && entry.role === "assistant") {
          const isIntermediate = projected && !item?.tail && lastTurns[turnNumber - 1]?.finalAssistantEntry !== entry;
          if (isIntermediate) el.dataset.intermediateReply = "";
          else delete el.dataset.intermediateReply;
          const closing = ownHistory ? item?.closing : undefined;
          if (closing?.files !== row.closing?.files || closing?.edits !== row.closing?.edits) {
            row.closing = closing;
            if (entry.text.includes("`")) row.needsMarkdown = true;
          }
          const files = row.actions && renderTurnTail(row.actions, item?.tail);
          messages?.renderTurn(el, row.actions, item?.tail, files);
        }
        if (row.restoreMasks) {
          row.restoreMasks();
          row.restoreMasks = undefined;
        }
        if (row.hydrated && (mode === "chat" || (row.record?.main ?? el).firstElementChild?.getAttribute("aria-expanded") === "true")) {
          if (messages) messages.render(row);
          else if (row.needsMarkdown && row.bodyEl) renderAssistant(row);
          else if (entry.role === "user" && !row.userContent && row.bodyEl) renderUser(row, false);
        }
        if (mode === "trajectory" && trajectoryModCache && trajectory) {
          if (row.record) row.record.attach(info);
          else row.record = trajectoryModCache.mountRecord(el,entry,info,controller,!ownHistory);
          if (row.tool) trajectory.applyCalls(entry,row.tool.element);
        }
        if (entry.role === "tool") {
          el.classList.toggle("rsi-subcall", !!item?.nested);
          if (item?.nested) el.style.setProperty("--depth", String(item.nested));
          row.tool?.setMounted(true);
        }
        return el;
      },
    });
    return {
      root, messages,
      render(
        entries: EntryList,
        mode: "chat" | "trajectory",
        modeChanged: boolean,
        localeChanged: boolean,
        query?: RegExp,
        layoutOpts?: VirtualListUpdateOptions & { resetMeasurements?: boolean },
      ) {
        const filterChanged = activeQuery !== query;
        const state = controller.store.getSnapshot();
        const running = ownHistory && state.activeSessionRunning
          && entries.at(-1)?.turnId !== state.lastTerminalTurn;
        const foldChanged = previousFoldRev !== foldRevision || lastRunning !== running;
        lastRunning = running;
        if (layoutOpts?.resetMeasurements || previousCoding !== codingTools) {
          previousCoding = codingTools;
          virtualList.clearMeasurements();
          clearRows();
        }
        activeLocale = localeStore.getSnapshot();
        const live = ownHistory ? state.liveEntries : undefined;
        const pending = mode === "chat" && live?.some(entry => entry.intentSeq !== undefined);
        const historyChanged = previous !== entries || modeChanged || localeChanged || foldChanged
          || (live !== liveSource && (pending || liveSource?.some(entry => entry.intentSeq !== undefined)))
          || filterChanged || layoutOpts?.resetMeasurements;
        if (modeChanged || localeChanged || !previous) {
          if (mode === "trajectory") {
            root.setAttribute("role","table");
            root.setAttribute("aria-label",t("view.trajectory"));
          } else if (modeChanged) {
            root.removeAttribute("role");
            root.removeAttribute("aria-label");
          }
        }
        if (historyChanged) {
          previousFoldRev = foldRevision;
          activeQuery = query;
          let projected = entries;
          if (pending) for (const entry of live!) if (entry.intentSeq !== undefined) projected = appendEntry(projected, entry);
          historyItems = projectItems(projected, mode);
          previous = entries;
        } else if (live === liveSource) {
          // Loading inherited history can move the unchanged local rows.
          if (layoutOpts?.anchor) virtualList.restoreMountedAnchor(layoutOpts.anchor);
          return historyItems.length + replies.length;
        }
        if (live && (live !== liveSource || modeChanged || filterChanged)) {
          liveSource = live;
          const shown = pending ? live.filter(entry => entry.intentSeq === undefined)
            : query ? live.filter(entry => matchesTrajectoryQuery(entry, query)) : live;
          if (!historyChanged && shown.length === replies.length && shown.every((entry, i) => entry.id === replies[i]!.key)) {
            // Update the list's live tail, including offscreen records for their next mount.
            for (let i = 0; i < replies.length; i++) {
              const item = replies[i]!;
              const entry = shown[i]!;
              if (entry === item.entry) continue;
              item.entry = entry;
              const row = reconciledEntries.get(entry.id);
              if (row?.el.parentNode) {
                buildOrUpdateArticle(row, entry, mode, false, item.showReasoning);
                messages?.render(row);
              }
            }
            if (layoutOpts?.anchorToEnd && virtualList.isVirtualized()) scrollBody.scrollTop = scrollBody.scrollHeight;
            return historyItems.length + replies.length;
          }
          replies = shown.map(entry => ({
            kind:"entry", key:entry.id, entry, turnNumber:0, showReasoning:true,
          }));
        }
        if (ownHistory && mode === "trajectory") trajectory?.sync(!!inheritedHistory);
        const items = replies.length ? historyItems.concat(replies) : historyItems;
        filtering = filterChanged && !!query;
        virtualList.update(items, mode, layoutOpts);
        filtering = false;
        return items.length;
      },
      releaseSession() {
        changePreview?.close();
        if (!previous) return;
        virtualList.update([], "chat");
        virtualList.clearMeasurements();
        clearRows();
        previous = liveSource = lastAssembledEntries = undefined;
        lastAssembledCoding = lastAssembledCards = undefined;
        historyItems = replies = [];
        lastTurns = [];
      },
      getTurns: () => lastTurns,
      observeRowResize: (el: HTMLElement) => virtualList.observeElement(el),
      prewarmTrajectory(entries: EntryList) {
        if (!trajectoryModCache || !trajectory || !entries.length) return;
        const state = controller.store.getSnapshot();
        if (state.viewMode !== "chat" || trajectoryQuery) return;
        const running = ownHistory && state.activeSessionRunning
          && entries.at(-1)?.turnId !== state.lastTerminalTurn;
        const projected = trajectory.project(flatEntries(entries), !ownHistory, running);
        if (ownHistory) trajectory.sync(Boolean(inheritedHistory));
        const start = Math.max(0, projected.length - 28);
        for (let i = start; i < projected.length; i++) {
          const entry = projected[i]!;
          const info = trajectory.row(entry, !ownHistory);
          let row = reconciledEntries.get(entry.id);
          if (!row) {
            row = { el: doc.createElement("article"), entry, inherited: !ownHistory };
            buildOrUpdateArticle(row, entry, "trajectory", false, true);
            row.record = trajectoryModCache.mountRecord(row.el, entry, info, controller, !ownHistory);
            reconciledEntries.set(entry.id, row);
          } else if (!row.el.parentNode) {
            if (!row.recordToggle && entry.role !== "tool") addRecordToggle(row, entry);
            row.renderedMode = "trajectory";
            if (row.record) row.record.attach(info);
            else row.record = trajectoryModCache.mountRecord(row.el, entry, info, controller, !ownHistory);
          } else if (!row.recordToggle && entry.role !== "tool") {
            addRecordToggle(row, entry);
          }
        }
      },
      scrollToKey: virtualList.scrollToKey,
      itemAtViewportOffset: virtualList.itemAtViewportOffset,
      captureAnchor: () => virtualList.captureAnchor(),
      isVirtualized: () => virtualList.isVirtualized(),
      isPinnedToEnd: () => virtualList.isPinnedToEnd(),
      dispose: () => {
        messages?.dispose();
        clearRows();
        virtualList.dispose();
      },
    };
  };
  const durableRows = makeTranscriptRows("current");

  let pendingReveal: {entry:ConversationEntry; inherited:boolean; focus:boolean} | undefined;
  let pendingTrajectoryAnchor: {
    anchorToEnd: boolean;
    inheritedAnchor: ReturnType<typeof durableRows.captureAnchor>;
    anchor: ReturnType<typeof durableRows.captureAnchor>;
  } | undefined;
  function revealRecord({entry,inherited}:{entry:ConversationEntry; inherited:boolean}, focus:boolean) {
    if (!trajectoryModCache) {
      pendingReveal = {entry, inherited, focus};
      void loadTrajectoryViewModule();
      return;
    }
    pendingReveal = undefined;
    const rows = inherited ? inheritedHistory?.rows : durableRows;
    const el = rows?.scrollToKey(entry.id, "start");
    const toggle = el?.querySelector<HTMLElement>(".rsi-record-toggle, .rsi-tool-result > summary");
    if (!el || !toggle) return;
    if (focus) {
      if (toggle.getAttribute("aria-expanded") === "false" || toggle.parentElement?.matches("details:not([open])")) toggle.click();
      toggle.focus({preventScroll:true});
    }
    el.scrollIntoView({block:"nearest"});
  }
  const flowHost = doc.createElement("div");
  flowHost.hidden = true;
  transcript.append(flowHost, durableRows.root, surfaceStrip);

  function mountInheritedHistory() {
    const rows = makeTranscriptRows("inherited");
    const divider = doc.createElement("div");
    divider.className = "rsi-inherited-divider";
    divider.setAttribute("role", "separator");
    const caption = doc.createElement("span");
    const label = doc.createElement("span");
    caption.append(icon(doc, "fork"), label);
    divider.append(caption);
    transcript.insertBefore(rows.root, durableRows.root);
    transcript.insertBefore(divider, durableRows.root);
    return {rows, divider, label};
  }
  let inheritedHistory: ReturnType<typeof mountInheritedHistory> | undefined;
  let previousTranscriptSessionId: string | null = null;
  let pendingSessionOpenAnchor = true;
  let deferredHeavyScrollTimer: ReturnType<typeof setTimeout> | undefined;

  const syncHistoryControls = (state: WorkbenchModelState) => {
    const hideEarlier = state.earlierHistoryBefore === null;
    const transferFocus = hideEarlier && doc.activeElement === earlierHistory;
    earlierHistory.hidden = hideEarlier;
    earlierHistory.ariaDisabled = String(state.loadingEarlierHistory);
    trajectoryTools.hidden = transcript.hidden || !state.activeSessionId || state.viewMode !== "trajectory";
    conversationBody.classList.toggle("rsi-tracing", !trajectoryTools.hidden);
    if (!transcript.hidden && trajectoryTools.hidden && trajectoryFilter.value) {
      trajectoryFilter.value = "";
      trajectoryQuery = undefined;
    }
    if (transferFocus) transcript.focus({preventScroll:true});
  };

  function flowSnapshot(state: WorkbenchModelState) {
    return {
      entries:flatEntries(state.entries), inheritedEntries:state.inheritedEntries, liveEntries:state.liveEntries,
      pendingInputs:state.queue.items, cwd:sessionCwd(state),
    };
  }

  let flowSource: Signal<ReturnType<typeof flowSnapshot>> | undefined;
  let nativeOffset: number | undefined;
  const chatFlow = composition.handles["conversation.chat.flow"]?.mountOutlet(flowHost, {
    visible:false,
    props(valid) {
      const source = flowSource = createSignal(flowSnapshot(controller.store.getSnapshot()));
      return {flow:{getSnapshot:() => valid() ? source.get() : null, subscribe:source.subscribe}};
    },
    onSelection(host, restore) {
      if (!host) flowSource = undefined;
      const replaced = !!host;
      if (durableRows.root.hidden !== replaced) {
        restore ||= transcript.contains(doc.activeElement) && doc.activeElement !== earlierHistory;
        if (replaced) nativeOffset = scrollBody.scrollTop;
        durableRows.root.hidden = replaced;
        if (inheritedHistory) {
          inheritedHistory.rows.root.hidden = replaced;
          inheritedHistory.divider.hidden = replaced;
        }
        if (replaced) {
          userTextRenderer.conceal();
          clearCommandView();
          quotePreview.dismiss();
          durableRows.messages?.show();
          lastDurableTurns = [];
          turnOutline.update(lastDurableTurns, readingWidth.getColumnWidth(), false);
        } else if (!transcript.hidden && displayedChat && displayedChat === controller.store.getSnapshot().activeSessionId) {
          renderTranscript();
        }
      }
      if (restore) transcript.focus({preventScroll:true});
    },
  });

  let renderedThrough: number | undefined;
  let readFrame: number | undefined;
  let readDelayTimer: ReturnType<typeof setTimeout> | undefined;
  let lastTurnCompletedAt = -Infinity;
  const {attention} = controller;
  function runReadingFrame() {
    if (readFrame !== undefined || renderedThrough === undefined || !displayedChat ||
        !attention.get(displayedChat)?.reading.unseen || doc.visibilityState !== "visible") return;
    readFrame = requestAnimationFrame(() => {
      readFrame = undefined;
      const state = controller.store.getSnapshot();
      if (!displayedChat || displayedChat !== state.activeSessionId || !state.connected || !state.historyLoaded ||
          renderedThrough === undefined || flowSource || trajectoryQuery || transcript.hidden ||
          doc.visibilityState !== "visible" || !doc.hasFocus() || !scrollBody.clientHeight ||
          transcript.closest("[inert]") || doc.querySelector("dialog[open]") ||
          scrollBody.scrollHeight - scrollBody.scrollTop - scrollBody.clientHeight > 1) return;
      void attention.acknowledge(displayedChat, renderedThrough)?.catch(attention.reportFailure);
    });
  }
  function scheduleReading() {
    if (readFrame !== undefined || readDelayTimer !== undefined || renderedThrough === undefined || !displayedChat ||
        !attention.get(displayedChat)?.reading.unseen || doc.visibilityState !== "visible") return;
    const sinceCompletion = performance.now() - lastTurnCompletedAt;
    if (sinceCompletion >= 0 && sinceCompletion < 140) {
      readDelayTimer = setTimeout(() => {
        readDelayTimer = undefined;
        runReadingFrame();
      }, 120);
      return;
    }
    runReadingFrame();
  }
  const stopReading = attention.rows.subscribe(scheduleReading);
  doc.defaultView?.addEventListener("focus", scheduleReading);
  doc.addEventListener("visibilitychange", scheduleReading);
  doc.addEventListener("close", scheduleReading, true);

  const renderTranscript = (prepended = false, controlsChanged = false, foldOnly = false) => {
    renderedThrough = undefined;
    const state = controller.store.getSnapshot();
    const sessionChanged = previousTranscriptSessionId !== state.activeSessionId;
    if (sessionChanged) {
      toBottom.hidden = true;
      pendingReveal = undefined;
      pendingTrajectoryAnchor = undefined;
      trajectory?.dispose();
      trajectory = undefined;
      previousTranscriptSessionId = state.activeSessionId;
      nativeOffset = undefined;
      pendingSessionOpenAnchor = true;
      if (transcript.hidden) releasePreviousSession();
    }
    if (transcript.hidden) return;
    const locale = localeStore.getSnapshot();
    const modeChanged = previousTranscriptMode !== state.viewMode;
    if (modeChanged) {
      clearCommandView();
      quotePreview.dismiss();
      if (statistics.popup.matches(":popover-open")) statistics.popup.hidePopover();
    }
    if (sessionChanged) userTextRenderer.conceal();
    const localeChanged = previousTranscriptLocale !== locale;
    if (nativeOffset !== undefined && !flowSource) {
      scrollBody.scrollTop = nativeOffset;
      nativeOffset = undefined;
      updateScrollPosition();
    }
    const savedAnchor = state.viewMode === "trajectory" ? pendingTrajectoryAnchor : undefined;
    pendingTrajectoryAnchor = undefined;
    const nearEnd = (foldOnly || modeChanged) && durableRows.isVirtualized()
      ? durableRows.isPinnedToEnd()
      : modeChanged && state.viewMode === "trajectory"
        ? scrollBody.scrollHeight - scrollBody.scrollTop - scrollBody.clientHeight <= 96
        : nearListEnd(scrollBody);
    const anchorToEnd = savedAnchor ? savedAnchor.anchorToEnd : !flowSource && !prepended && !trajectoryQuery && (
      pendingSessionOpenAnchor || nearEnd
    );
    const keepRow = !flowSource && !anchorToEnd && (prepended || modeChanged);
    const inheritedAnchor = savedAnchor
      ? savedAnchor.inheritedAnchor
      : ((keepRow ? inheritedHistory?.rows.captureAnchor() : null) ?? null);
    const anchor = savedAnchor ? savedAnchor.anchor : (keepRow && !inheritedAnchor ? durableRows.captureAnchor() : null);
    if (trajectory && localeChanged) {
      trajectory.dispose();
      trajectory = undefined;
    }
    if (state.viewMode === "trajectory") {
      if (!trajectoryModCache) {
        pendingTrajectoryAnchor = { anchorToEnd, inheritedAnchor, anchor };
        if (displayedChat !== null) {
          displayedChat = null;
          durableRows.messages?.show(isBlank(state) ? undefined : state.viewMode);
          chatFlow?.show(false);
          readingWidth.setActive(false);
          if (!turnOutline.nav.hidden) turnOutline.update(lastDurableTurns, 0, false);
          syncStatistics();
        }
        void loadTrajectoryViewModule().then(() => {
          if (!workbenchDisposed && controller.store.getSnapshot().viewMode === "trajectory") {
            renderTranscript(false, true);
          }
        });
        return;
      }
      trajectory ??= trajectoryModCache.createTrajectoryView(
        trajectoryTools,trajectoryFilter,filterStatus,transcript,controller,revealRecord,() => {
          foldRevision++;
          renderTranscript(false,false,true);
        },
      );
      if (modeChanged) trajectory.setActive(true);
    } else if (trajectory && modeChanged) {
      trajectory.setActive(false);
    }
    const targetLabelledBy = state.viewMode === "trajectory" ? "rsi-tab-trajectory" : "rsi-tab-chat";
    const empty = isBlank(state);
    if (state.activeSessionId && transcript.getAttribute("aria-labelledby") !== targetLabelledBy) {
      transcript.setAttribute("aria-labelledby", targetLabelledBy);
    }
    if (controlsChanged) syncHistoryControls(state);
    if (localeChanged) {
      earlierHistory.textContent = t("history.earlier");
      toBottom.title = t("history.latest");
      toBottom.setAttribute("aria-label", toBottom.title);
    }
    if (empty) {
      if (localeChanged || !emptyPlaceholderEl.parentElement) {
        headingText.textContent = t("empty.heading");
        previewLabel.textContent = t("empty.preview");
      }
      if (!emptyPlaceholderEl.parentElement) {
        transcript.insertBefore(emptyPlaceholderEl, surfaceStrip);
      }
    } else if (emptyPlaceholderEl.parentElement) {
      emptyPlaceholderEl.remove();
    }
    if (empty || frameHero || sessionChanged) showHome();
    const chat = !empty && state.viewMode === "chat" ? state.activeSessionId : null;
    const changed = displayedChat !== chat;
    if (changed) {
      displayedChat = chat;
      toBottom.hidden = true;
      if (!chat) durableRows.messages?.show(empty ? undefined : state.viewMode);
      chatFlow?.show(chat !== null);
      readingWidth.setActive(chat !== null);
      if (chat === null && !turnOutline.nav.hidden) {
        turnOutline.update(lastDurableTurns, 0, false);
      }
    }
    if (changed || modeChanged || sessionChanged) syncStatistics();
    if (flowSource) {
      if (sessionChanged) releasePreviousSession();
      return;
    }
    previousTranscriptMode = state.viewMode;
    previousTranscriptLocale = locale;
    let inherited = 0;
    if (state.inheritedEntries.length) {
      const mounted = inheritedHistory ?? mountInheritedHistory();
      if (!inheritedHistory || localeChanged) {
        const label = t("history.inherited");
        mounted.label.textContent = label;
        mounted.divider.setAttribute("aria-label", label);
      }
      inheritedHistory = mounted;
      inherited = mounted.rows.render(
        state.inheritedEntries, state.viewMode, modeChanged, localeChanged, trajectoryQuery,
        {anchor:inheritedAnchor, resetMeasurements:sessionChanged},
      );
      if (mounted.divider.hidden !== (inherited === 0)) mounted.divider.hidden = inherited === 0;
    } else clearInherited();
    const durable = durableRows.render(
      state.entries,
      state.viewMode,
      modeChanged,
      localeChanged,
      trajectoryQuery,
      { anchorToEnd, anchor, resetMeasurements: sessionChanged },
    );
    if (!changed || chat) durableRows.messages?.show(empty ? undefined : state.viewMode);
    if (chat && durable && state.completedThrough !== undefined) {
      renderedThrough = state.completedThrough;
      scheduleReading();
    }
    if (chat && codingTools && state.entries.length >= 32) {
      queueMicrotask(() => {
        if (workbenchDisposed) return;
        const warm = (mod: NonNullable<typeof trajectoryModCache>) => {
          if (workbenchDisposed) return;
          const snap = controller.store.getSnapshot();
          if (!snap.activeSessionId || snap.viewMode !== "chat" || trajectoryQuery) return;
          trajectory ??= mod.createTrajectoryView(
            trajectoryTools, trajectoryFilter, filterStatus, transcript, controller, revealRecord, () => {
              foldRevision++;
              renderTranscript(false, false, true);
            },
          );
          if (snap.entries.length) durableRows.prewarmTrajectory(snap.entries);
        };
        if (trajectoryModCache) warm(trajectoryModCache);
        else void loadTrajectoryViewModule().then(warm);
      });
    }
    if (state.viewMode !== "trajectory") trajectory?.sync(!!inheritedHistory);
    const matches = inherited + durable;
    if (matches > 0) pendingSessionOpenAnchor = false;
    const status = trajectoryQuery && !matches ? t("trajectory.noMatches") : "";
    if (filterStatus.textContent !== status) filterStatus.textContent = status;
    if (deferredHeavyScrollTimer !== undefined) {
      clearTimeout(deferredHeavyScrollTimer);
      deferredHeavyScrollTimer = undefined;
    }
    if (matches && anchorToEnd && !durableRows.isVirtualized()) {
      const tailLen = Math.max(
        state.entries.at(-1)?.text.length ?? 0,
        state.liveEntries.at(-1)?.text.length ?? 0,
      );
      if (state.activeSessionRunning && tailLen >= 16_384 && typeof doc.defaultView?.setTimeout === "function") {
        deferredHeavyScrollTimer = setTimeout(() => {
          deferredHeavyScrollTimer = undefined;
          if (!workbenchDisposed && !transcript.hidden && !durableRows.isVirtualized()) {
            scrollBody.scrollTop = scrollBody.scrollHeight;
          }
        }, 0);
      } else {
        scrollBody.scrollTop = scrollBody.scrollHeight;
      }
    }
    if (pendingReveal) {
      const target = pendingReveal;
      pendingReveal = undefined;
      if (state.viewMode === "trajectory" && trajectoryModCache) {
        revealRecord(target, target.focus);
      }
    }
    if (chat !== null) {
      const turns = durableRows.getTurns();
      if (lastDurableTurns !== turns || changed) {
        lastDurableTurns = turns;
        const entering = turnOutline.nav.hidden;
        turnOutline.update(turns, readingWidth.getColumnWidth(), true);
        if (entering || changed) scheduleActiveTurn();
      }
    } else if (!turnOutline.nav.hidden) {
      turnOutline.update(lastDurableTurns, 0, false);
    }
  };
  function releasePreviousSession() {
    durableRows.releaseSession();
    clearInherited();
    emptyPlaceholderEl.remove();
  }

  function clearInherited() {
    if (!inheritedHistory) return;
    inheritedHistory.rows.dispose();
    inheritedHistory.rows.root.remove();
    inheritedHistory.divider.remove();
    inheritedHistory = undefined;
  }

  function syncNativeReading(hidden: boolean) {
    if (hidden && !transcript.hidden && !flowSource) nativeOffset = scrollBody.scrollTop;
    transcript.hidden = hidden;
    syncStagePanels();
    if (!transcript.hidden) return renderTranscript(false, true);
    userTextRenderer.conceal();
    clearCommandView();
    quotePreview.dismiss();
    trajectoryTools.hidden = true;
    toBottom.hidden = true;
    conversationBody.classList.remove("rsi-tracing");
    durableRows.messages?.show();
    if (displayedChat !== null) {
      displayedChat = null;
      chatFlow?.show(false);
      readingWidth.setActive(false);
    }
    syncStatistics();
    lastDurableTurns = [];
    turnOutline.update(lastDurableTurns, readingWidth.getColumnWidth(), false);
    showHome();
  }

  let reading: HTMLElement | undefined;
  function selectReading(_host: HTMLElement | null, restore: boolean) {
    const selected = !sharedReading.hidden ? sharedReading : !sessionReading.hidden ? sessionReading : undefined;
    if (reading !== selected) {
      restore ||= transcript.contains(doc.activeElement) || !!views?.element.contains(doc.activeElement) ||
        !!views?.panel?.contains(doc.activeElement);
      reading = selected;
      syncNativeVisibility();
    }
    if (restore && !mainArea.hidden) {
      const target = selected?.querySelector<HTMLElement>('button:enabled, a[href], input:enabled, [tabindex="0"]') ??
        selected ?? views?.panel ?? transcript;
      target.focus({preventScroll:true});
    }
  }

  function syncNativeVisibility() {
    if (views) views.syncVisibility();
    else {
      const hidden = !!reading || !!mainArea.hidden;
      if (transcript.hidden === hidden) return;
      syncNativeReading(hidden);
    }
  }

  function syncReadingVisibility() {
    if (mainReading) mainReading.show(!mainArea.hidden);
    else scopedReading?.show(!mainArea.hidden);
    syncNativeVisibility();
  }

  sharedReading.tabIndex = sessionReading.tabIndex = -1;
  const scopedReading = composition.handles["conversation.session"]?.mountOutlet(sessionReading, {
    visible:false, onSelection:selectReading,
  });
  const mainReading = composition.handles["main.conversation"]?.mountOutlet(sharedReading, {
    visible:false,
    onSelection(host, restore) {
      scopedReading?.show(!mainArea.hidden && !host);
      selectReading(host, restore);
    },
  });
  trajectoryFilter.addEventListener("input", () => {
    const text = trajectoryFilter.value.trim();
    trajectoryQuery = text ? new RegExp(text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "iu") : undefined;
    renderTranscript();
    scrollBody.scrollTop = 0;
  });

  function syncQuestionTakeover(state: WorkbenchModelState) {
    const questionTakeover = Boolean(state.questions.length && !state.questions[0]?.review);
    composerCard.hidden = questionTakeover;
    if (questionTakeover) statistics.dock.hidden = true;
    else syncStatistics();
  }
  let realInteractions: ReturnType<typeof createInteractionCards> | undefined;
  let interactionKey: string | undefined;
  const interactions = {
    render(localeChanged = false): string | undefined {
      const snap = controller.store.getSnapshot();
      if (!realInteractions && !snap.approvals.length && !snap.questions.length) return undefined;
      realInteractions ??= createInteractionCards(
        interactionZone, controller, slots,
        composition.handles["conversation.approval.detail"],
        composition.handles["conversation.plan-review.actions"],
      );
      return realInteractions.render(localeChanged);
    },
    dispose() {
      realInteractions?.dispose();
    },
  };
  interactionKey = interactions.render();
  syncQuestionTakeover(controller.store.getSnapshot());

  let nativeRequest = false;
  function openNativeInspector(tab: BuiltinRightDockTab) {
    requestPane(() => dock.selectRightTab({kind:"builtin", tab}));
  }

  function requestPane(select:() => void) {
    nativeRequest = true;
    try {
      select();
      if (rightbar?.covered) renderRightDock();
      else if (primaryHost()?.custom) primaryHost()?.outlet?.show(false);
    } finally { nativeRequest = false; }
  }

  const openHistoryDocument:OpenHistory = ({type, seq}) =>
    requestPane(() => dock.openDocument({type, seq, id:type + "-" + seq}));

  function openPresentedFile(file?: WorkspaceFileSelection, split = false) {
    if (!file) return split ? dock.openInSplit({kind:"builtin",tab:"files"}) : openNativeInspector("files");
    const active = selectedDocument(dock.store.getSnapshot());
    const readPane = primaryHost()?.controls;
    if (readPane?.openFile && active?.type === "file" && active.path === file.path && active.line === file.line) {
      void readPane.openFile(file);
      return;
    }
    requestPane(() => dock.openDocument({type:"file", ...file, id:"file-" + file.path},{split}));
  }

  interface PaneControls {
    tab: "guide" | "files" | "tasks" | "terminal" | "document" | "chat" | "plugin" | "browser" | "review";
    closePreview?: () => void;
    readonly statusButton?: HTMLButtonElement;
    openFile?: (file: WorkspaceFileSelection) => Promise<void>;
    syncFiles?: () => void;
    dispose: () => void; sync?: () => void; fit?: () => { cols: number; rows: number } | undefined; focusFiles?: (path?:string) => void;
  }
  const tabHosts = createTabHostPool(createInspectorHost);
  const primaryHost = () => tabHosts.get(dock.store.getSnapshot().rightTab);

  function releaseBrowsers() {
    for (const entry of mountedBrowsers.values()) entry.handle.dispose();
    mountedBrowsers.clear();
  }
  function closeAndForgetBrowserTab(id: string) {
    const entry = mountedBrowsers.get(id);
    if (entry) {
      entry.handle.dispose();
      mountedBrowsers.delete(id);
    }
    const saved = dock.store.getSnapshot().browserTabs.find(tab => tab.id === id)?.target;
    dock.closeBrowserTab(id);
    if (saved) saveBrowserCheckpoints(dock.store.getSnapshot().browserTabs);
  }

  let dockTabs: ReturnType<typeof buildDockHeader> | undefined;
  function releaseDockViews() {
    inspectorDrag.cancel();
    tabHosts.clear();
    secondaryHeader?.dispose();
    secondaryHeader = undefined;
    splitSize.divider.remove();
    rightAside.style.gridTemplateColumns = "";
    dockTabs?.dispose();
    dockTabs = undefined;
  }

  function revealSelectedTab() {
    if (dock.store.getSnapshot().openTabs.length < 2) return;
    doc.getElementById("rsi-inspector-selected")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  function inspectorClose() {
    const button = iconButton("sidebar", t("dock.collapse"), () => toggleInspector());
    button.dataset.action = "close-inspector";
    return button;
  }

  function selectInspectorTab(tab: RightDockTab, keyboard = true, options?: { replaceGuide?: boolean }) {
    const reviewStarted = prepareReviewOpen(tab, true);
    dock.selectRightTab(tab, options);
    if (keyboard) doc.getElementById("rsi-inspector-selected")?.focus();
    if (!reviewStarted) activateInspectorTab(tab, true);
  }

  let selectedShell: string | undefined;
  function terminalTitle(key: string) {
    const tabs = controller.store.getSnapshot().terminalTabs;
    const index = tabs.findIndex(tab => tab.key === key);
    const tab = tabs[index];
    if (!tab) return {title:t("dock.terminal")};
    const title = tab.title ?? (tabs.length === 1 ? tab.shell : `${tab.shell} ${index + 1}`);
    const badge = tab.agentControlled ? t("terminal.agent")
      : tab.sandbox && tab.sandbox !== "danger-full-access" ? t("terminal.sandbox") : undefined;
    return {title,badge};
  }
  async function newTerminal(shell?: string) {
    const {terminalTabs} = controller.store.getSnapshot();
    const fitted = primaryHost()?.controls?.fit?.();
    const opened = await controller.openTerminal(fitted?.cols, fitted?.rows, {
      shell:shell ?? selectedShell, createNew:!!shell || terminalTabs.length > 0,
    });
    if (!opened || workbenchDisposed) return;
    if (shell) selectedShell = shell;
    const key = controller.store.getSnapshot().activeTerminalKey;
    if (key) dock.selectRightTab({kind:"terminal",id:key},{replaceGuide:true});
  }
  async function terminalShells() {
    if (!controller.store.getSnapshot().activeSessionId && !await controller.createSession()) return [];
    const catalog = await controller.loadTerminalTabs();
    return catalog?.shells.map(shell => ({
      id:"shell-" + shell.id,label:shell.label,
      icon:(selectedShell ? shell.id === selectedShell : shell.is_default) ? "check" as const : undefined,
      onSelect:() => newTerminal(shell.id),
    })) ?? [];
  }

  function addBrowserTab(options?: { replaceGuide?: boolean }) {
    mountedBrowsers.get(dock.openBrowserTab(options))?.handle.focusAddress();
  }

  function cleanupRemovedBrowsers() {
    const liveIds = new Set(dock.store.getSnapshot().browserTabs.map(tab => tab.id));
    let removed = false;
    for (const [id, entry] of mountedBrowsers) {
      if (liveIds.has(id)) continue;
      entry.handle.dispose();
      mountedBrowsers.delete(id);
      removed = true;
    }
    if (removed) saveBrowserCheckpoints(dock.store.getSnapshot().browserTabs);
  }

  function closeInspectorTab(tab: RightDockTab) {
    if (tab.kind === "terminal") {
      void controller.closeTerminalTab(tab.id);
      return;
    }
    if (tab.kind === "browser") {
      closeAndForgetBrowserTab(tab.id);
      return;
    }
    if (tab.kind === "chat") {
      sideChat.close(tab.id);
      return;
    }
    dock.closeTab(tab);
  }

  function closeOtherInspectorTabs(tab: RightDockTab) {
    for (const item of dock.store.getSnapshot().openTabs) {
      if (item.kind === "terminal" && !rightDockTabEquals(tab,item)) closeInspectorTab(item);
    }
    dock.closeOtherTabs(tab);
    cleanupRemovedBrowsers();
  }

  function closeRightInspectorTabs(tab: RightDockTab) {
    const {openTabs} = dock.store.getSnapshot();
    for (const item of openTabs.slice(openTabs.indexOf(tab) + 1)) {
      if (item.kind === "terminal") closeInspectorTab(item);
    }
    dock.closeTabsToRight(tab);
    cleanupRemovedBrowsers();
  }

  function toggleWebBrowserFeature() {
    browserFeatureEnabled = !browserFeatureEnabled;
    writeWebSidebarBrowserEnabled(browserFeatureEnabled);
    if (!browserFeatureEnabled) releaseBrowsers();
    dock.resetBrowserTabs(browserFeatureEnabled ? loadBrowserCheckpoints(browserOrigin) : []);
    if (primaryHost()?.controls?.tab === "guide") renderRightDock();
  }

  transcript.addEventListener("click", event => {
    if (!browserFeatureEnabled || !panelArea.hidden || event.defaultPrevented || event.button ||
        event.altKey || event.metaKey || event.ctrlKey || event.shiftKey ||
        !(event.target instanceof Element) || controller.store.getSnapshot().viewMode !== "chat") return;
    const link = event.target.closest<HTMLAnchorElement>(".rsi-entry-assistant a[href]");
    if (!link || link.hasAttribute("download") || (link.protocol !== "https:" && link.protocol !== "http:") ||
        controller.preferences.store.getSnapshot().link_opening === "new-tab") return;
    event.preventDefault();
    mountedBrowsers.get(dock.openBrowserTab())?.handle.loadUrl(link.href);
  });

  function dragDockTab(tab: RightDockTab, event: PointerEvent) {
    const state = dock.store.getSnapshot();
    if (!event.isPrimary || event.button !== 0 || state.isCompactViewport) return;
    const chip = event.currentTarget as HTMLElement;
    const {pointerId} = event;
    const listeners = new AbortController();
    const {signal} = listeners;
    const bounds = rightAside.getBoundingClientRect();
    let destination: RightDockTab | undefined;
    let over: HTMLElement | undefined;
    let dragging = false;

    function end() {
      listeners.abort();
      if (chip.hasPointerCapture(pointerId)) chip.releasePointerCapture(pointerId);
      over?.removeAttribute("data-drag-over");
      delete rightAside.dataset.dropZone;
      chip.removeAttribute("data-dragging");
    }
    function move(e: PointerEvent) {
      if (pointerId !== e.pointerId) return;
      if (!dragging) {
        if (Math.hypot(e.clientX - event.clientX, e.clientY - event.clientY) < 6) return;
        dragging = true;
        chip.setPointerCapture(pointerId);
        chip.dataset.dragging = "";
      }
      const hit = doc.elementFromPoint(e.clientX,e.clientY)?.closest<HTMLElement>("[data-dock-strip-tab]");
      if (over !== hit) {
        over?.removeAttribute("data-drag-over");
        over = hit ?? undefined;
        if (over) over.dataset.dragOver = "";
        destination = over ? state.openTabs.find(item => rightDockTabDatasetValue(item) === over!.dataset.dockStripTab) : undefined;
      }
      const outside = e.clientX < bounds.left || e.clientX >= bounds.right || e.clientY < bounds.top || e.clientY > bounds.bottom;
      if (destination || outside) delete rightAside.dataset.dropZone;
      else rightAside.dataset.dropZone = e.clientX >= bounds.left + bounds.width*0.55 ? "right" : "center";
    }
    window.addEventListener("pointermove",move,{signal});
    window.addEventListener("pointercancel",end,{signal});
    window.addEventListener("blur",end,{signal});
    window.addEventListener("pointerup",e => {
      if (pointerId !== e.pointerId) return;
      move(e);
      const zone = rightAside.dataset.dropZone;
      end();
      if (!dragging || !chip.isConnected) return;
      const suppress = (click:MouseEvent) => { click.stopImmediatePropagation(); click.preventDefault(); };
      chip.addEventListener("click",suppress,true);
      setTimeout(() => chip.removeEventListener("click",suppress,true),0);
      if (destination) dock.moveTab(tab,destination);
      else if (zone === "right") dock.openInSplit(tab);
      else if (zone === "center") selectInspectorTab(tab,false);
      else dock.floatTab(tab,{x:e.clientX - 64,y:e.clientY - 20,width:Math.min(bounds.width,580),height:640});
    },{signal});
  }

  function buildDockHeader(dockState: DockLayoutState, secondary = false) {
    const header = doc.createElement("div");
    header.className = "rsi-dock-header";
    if (secondary) header.classList.add("rsi-dock-secondary-header");
    const tabs = createInspectorTabs(doc, pluginTabs, slots, composition.handles, {
      secondary,
      select: (tab, keyboard) => selectInspectorTab(tab, keyboard),
      terminal:terminalTitle, renameTerminal:(key,title) => void controller.renameTerminalTab(key,title),
      close: closeInspectorTab, closeOthers: closeOtherInspectorTabs, closeRight: closeRightInspectorTabs,
      pinGuide: dock.pinGuide, splitWith:dock.openInSplit, drag:dragDockTab,
    });
    const addTabBtn = iconButton("add", t("dock.addTab"), () => {
      if (secondary) dock.openInSplit({kind:"builtin",tab:"guide"});
      else selectInspectorTab({kind:"builtin",tab:"guide"},false);
    });
    addTabBtn.className = "rsi-dock-add";
    addTabBtn.dataset.dockAction = "add-tab";
    const pin = iconButton("pin", t("dock.pinGuide"),dock.pinGuide);
    pin.className = "rsi-dock-icon-btn";
    pin.dataset.dockAction = "pin-guide";
    const fill = doc.createElement("div");
    fill.className = "rsi-dock-fill";
    const splitBtn = iconButton("split", t("dock.split"), dock.toggleSplit);
    splitBtn.className = "rsi-dock-icon-btn";
    splitBtn.dataset.dockAction = "split";
    const floatBtn = iconButton("float", t("dock.float"), () => {
      const state = dock.store.getSnapshot();
      dock.floatTab(secondary && state.secondaryTab || state.rightTab);
    });
    floatBtn.className = "rsi-dock-icon-btn";
    floatBtn.dataset.dockAction = secondary ? "float-secondary" : "float";
    const fullscreenBtn = iconButton("fullscreen", t("dock.fullscreen"), dock.toggleFullscreen);
    fullscreenBtn.className = "rsi-dock-icon-btn";
    fullscreenBtn.dataset.dockAction = "fullscreen";
    const closeBtn = inspectorClose();
    closeBtn.className = "rsi-dock-icon-btn";
    const chrome = doc.createElement("div");
    chrome.className = "rsi-dock-chrome";
    chrome.append(floatBtn);
    chrome.append(fullscreenBtn,closeBtn);
    header.append(tabs.strip,pin,addTabBtn,fill);
    if (!secondary) header.append(splitBtn);
    header.append(chrome);

    let lastFullscreen: boolean | undefined;
    function syncControls(state: DockLayoutState) {
      const rightTab = secondary && state.secondaryTab || state.rightTab;
      const openTabs = secondary ? [rightTab] : primaryTabs(state);
      tabs.update({...state,rightTab,openTabs});
      addTabBtn.hidden = state.openTabs.some(isGuideTab);
      pin.hidden = !isGuideTab(rightTab);
      pin.setAttribute("aria-pressed",String(state.guidePinned));
      pin.title = t(state.guidePinned ? "dock.unpinGuide" : "dock.pinGuide");
      pin.setAttribute("aria-label",pin.title);
      splitBtn.setAttribute("aria-pressed", String(state.secondaryTab !== null));
      splitBtn.title = t(state.secondaryTab ? "dock.unsplit" : "dock.split");
      splitBtn.setAttribute("aria-label",splitBtn.title);
      floatBtn.hidden = isGuideTab(rightTab) && openTabs.length === 1;
      if (lastFullscreen !== state.fullscreen) {
        lastFullscreen = state.fullscreen;
        fullscreenBtn.setAttribute("aria-pressed", String(state.fullscreen));
        const fsLabel = t(state.fullscreen ? "dock.exitFullscreen" : "dock.fullscreen");
        fullscreenBtn.title = fsLabel;
        fullscreenBtn.setAttribute("aria-label",fsLabel);
        fullscreenBtn.replaceChildren(icon(doc,state.fullscreen ? "exit-fullscreen" : "fullscreen"));
      }
    }
    syncControls(dockState);
    return { header, closeBtn, update:syncControls, dispose() { tabs.dispose(); header.remove(); } };
  }

  let secondaryHeader: ReturnType<typeof buildDockHeader> | undefined;
  const splitSize = createSplitDivider(rightAside,dock.setSplitRatio,inspectorDrag.bind);
  rightAside.addEventListener("keydown", event => {
    if (event.isComposing || event.defaultPrevented || event.altKey || !(event.ctrlKey || event.metaKey) ||
        event.code !== "KeyZ" || (event.target as Element).closest("textarea,input,[contenteditable=true],[data-terminal]")) return;
    if (event.shiftKey ? dock.redo() : dock.undo()) event.preventDefault();
  });


  function openComparison(turn:string, path?:string) {
    openNativeInspector("review");
    rightAside.querySelector<HTMLButtonElement>('[data-action="close-inspector"]')?.focus();
    void controller.loadDiffReview({kind:"open", turn, path});
  }

  function updateTurnComparison(button: HTMLElement, state: WorkbenchModelState) {
    const selected = button.dataset.turnId === (state.reviewTurn ?? state.reviewPage?.turn);
    const page = selected ? state.reviewPage : undefined;
    const summary = button.querySelector("span")!;
    let label = "";
    let description = "";
    if (page?.phase === "complete" && page.changed_files > 0) {
      const path = page.changed_files === 1 ? state.reviewFiles[0]?.path : undefined;
      label = path ? path.slice(path.lastIndexOf("/") + 1) : t("review.fileCount", {count:page.changed_files});
      description = t("review.totals", {label, added:page.added_lines, removed:page.removed_lines});
      showTotals(button, page.added_lines, page.removed_lines);
      button.title = path ?? label;
    } else {
      button.querySelector(".rsi-turn-totals")?.remove();
      button.title = button.getAttribute("aria-label")!;
      if (selected) {
        switch (state.reviewStatus) {
          case "loading": label = t("review.loading"); break;
          case "pending": label = t("review.capturing"); break;
          case "expired": label = t("review.captureExpired"); break;
          case "failed": label = t("review.unavailable"); break;
          case "ready": label = t(!page ? "review.unavailable" :
            page.phase === "partial" ? "review.partial" : "review.noChanges"); break;
        }
      }
    }
    if (summary.textContent !== label) summary.textContent = label;
    button.parentElement?.toggleAttribute("data-review-active", selected);
    if (selected) button.setAttribute("aria-description", description || label);
    else button.removeAttribute("aria-description");
  }

  let reviewView: ReviewView = {mode:"unified", page:1};

  let clearReviewHighlights: (() => void) | undefined;
  let reviewActions: (() => void) | undefined;
  function releaseReview() {
    reviewActions?.();
    reviewActions = undefined;
    clearReviewHighlights?.();
    clearReviewHighlights = undefined;
  }

  function renderReviewResult(content: HTMLElement, state: WorkbenchModelState, fileControls?: HTMLElement) {
    releaseReview();
    const owner = composition.handles["deliverables.review.file.actions"];
    const path = state.reviewFile;
    if (owner && path && state.reviewStatus === "ready") {
      const name = path.slice(path.lastIndexOf("/") + 1);
      const show = createFileActions(content, name, path,
        () => openPresentedFile({path:workspacePathHex(path), name}),
        () => doc.getElementById("rsi-inspector-selected")?.focus());
      const sync = () => show(slots.contributionsFor(owner.name).length ? owner : undefined);
      const stop = slots.subscribe(owner.name, sync);
      reviewActions = () => { stop(); show(); };
      sync();
    }
    const review = state.reviewPage;
    if (state.reviewTurn) {
      const latest = doc.createElement("button");
      latest.type = "button";
      latest.className = "rsi-btn";
      latest.dataset.reviewControl = "latest";
      latest.textContent = t("review.showLatest");
      latest.onclick = () => void controller.loadDiffReview();
      content.append(latest);
    }
    if (review?.phase === "partial") {
      const notice = doc.createElement("p");
      notice.setAttribute("role", "status");
      const reasons = review.omissions.map(({kind, count}) => {
        const label = t(`review.omission.${kind}`);
        return count > 1 ? t("review.omissionCount", {label, count}) : label;
      });
      notice.textContent = reasons.length ? t("review.partialReasons", {reasons:reasons.join(t("review.separator"))}) : t("review.partial");
      content.append(notice);
    }
    if (state.reviewStatus === "loading" || state.reviewStatus === "failed" ||
        state.reviewStatus === "expired" || state.reviewStatus === "pending") {
      const alert = doc.createElement("p");
      alert.setAttribute("role", "status");
      alert.textContent = t(`review.${state.reviewStatus}`);
      content.append(alert);
      if (state.reviewStatus === "loading") {
        alert.dataset.reviewControl = "loading";
        alert.tabIndex = -1;
        return;
      }
      const refresh = doc.createElement("button");
      refresh.type = "button";
      refresh.className = "rsi-btn";
      refresh.dataset.reviewControl = "refresh";
      refresh.textContent = t("tasks.refresh");
      refresh.onclick = () => void controller.loadDiffReview({kind:"refresh"});
      content.append(refresh);
    } else if (state.reviewHunks.length === 0 && (review?.phase !== "partial" || review.changed_files > 0)) {
      const empty = doc.createElement("p");
      empty.textContent = t(!review ? "review.none" : review.changed_files === 0 ? "review.empty" : "review.noHunks");
      content.appendChild(empty);
    } else if (state.reviewHunks.length) {
      if (reviewLinesModCache) {
        clearReviewHighlights = reviewLinesModCache.renderReviewLines(content, state.reviewHunks, reviewView, state.reviewFile ?? undefined, fileControls);
      } else {
        if (fileControls) content.prepend(fileControls);
        void loadReviewLinesModule().then(() => {
          if (workbenchDisposed || !content.isConnected) return;
          const latest = controller.store.getSnapshot();
          if (content.classList.contains("rsi-dock-secondary")) {
            content.replaceChildren();
            renderReviewResult(content, latest);
          } else {
            const closeBtn = rightAside.querySelector<HTMLElement>('[data-action="close-inspector"]');
            if (closeBtn) renderReviewPane(content, closeBtn, latest);
          }
        });
      }
      return;
    }
    if (fileControls) content.prepend(fileControls);
  }

  function renderReviewPane(content: HTMLElement, closeBtn: HTMLElement, state: WorkbenchModelState) {
    const focusedReview = rightAside.contains(doc.activeElement)
      ? (doc.activeElement as HTMLElement).dataset.reviewControl : undefined;
    content.replaceChildren();
    closeBtn.dataset.reviewControl = "close";
    let fileControls: HTMLElement | undefined;
    if (state.reviewFiles.length > 0) {
      const controls = doc.createElement("div");
      controls.className = "rsi-review-files";
      const fileSelect = doc.createElement("select");
      fileSelect.className = "rsi-select";
      fileSelect.setAttribute("aria-label", t("review.changedFile"));
      fileSelect.dataset.reviewControl = "file";
      for (const rf of state.reviewFiles) {
        const opt = doc.createElement("option");
        opt.value = rf.path;
        opt.textContent = `${rf.path} (+${rf.added} -${rf.removed})`;
        fileSelect.appendChild(opt);
      }
      if (state.reviewFile) {
        fileSelect.value = state.reviewFile;
        if (fileSelect.selectedIndex === -1) {
          fileSelect.add(new Option(state.reviewFile, state.reviewFile, true, true));
        }
      }
      fileSelect.addEventListener("change", () => {
        if (fileSelect.value) {
          void controller.loadDiffReview({kind: "select", path: fileSelect.value});
        }
      });
      controls.append(fileSelect);
      for (const direction of ["previous", "next"] as const) {
        const page = state.reviewPage;
        if (!page || (direction === "previous" ? !page.previous.length : page.next === null)) continue;
        const more = doc.createElement("button");
        more.type = "button";
        more.dataset.reviewControl = direction;
        more.className = "rsi-btn";
        more.textContent = t(direction === "previous" ? "review.previousFiles" : "review.nextFiles");
        more.onclick = () => void controller.loadDiffReview({kind: "page", direction});
        controls.append(more);
      }
      fileControls = controls;
    }

    renderReviewResult(content, state, fileControls);
    if (focusedReview) {
      const control = focusedReview === "close" ? closeBtn :
        content.querySelector<HTMLElement>(`[data-review-control="${CSS.escape(focusedReview)}"]`)
        ?? content.querySelector<HTMLElement>('[data-review-control="loading"]')
        ?? content.querySelector<HTMLElement>("[data-review-control]") ?? closeBtn;
      control.focus({preventScroll:true});
    }
  }

  function layoutInspector(state: DockLayoutState) {
    rightAside.classList.toggle("is-floating-only",!state.rightOpen);
    rightAside.classList.toggle("is-fullscreen",state.rightOpen && state.fullscreen);
    inspectorSize.divider.hidden = rightAside.hidden || !state.rightOpen || state.fullscreen;
  }

  function mountFiles(content: HTMLElement, close: HTMLButtonElement, sessionId: string, file?: WorkspaceFileSelection) {
    return mountWorkspaceFiles(content, close, controller, observationsFor(sessionId)!, fileTransfers, localLauncher,
      slots, composition.handles, file, selected => {
        const split = !!content.closest(".rsi-dock-secondary");
        openPresentedFile(selected, split);
        if (!selected && file) {
          dock.closeDocument("file-" + file.path);
          const layout = dock.store.getSnapshot();
          const focused = split ? layout.secondaryTab : layout.rightTab;
          if (focused) tabHosts.get(focused)?.controls?.focusFiles?.(file.path);
        }
      });
  }

  const dropZone = doc.createElement("div");
  dropZone.className = "rsi-session-drop";
  dropZone.hidden = true;
  shell.append(dropZone);
  function clearSessionDrop() {
    dropZone.hidden = true;
    delete rightAside.dataset.dropZone;
  }
  shell.addEventListener("dragover",event => {
    const transfer = event.dataTransfer;
    if (!transfer?.types.includes("application/x-rsi-session") || !fileTransfers.canDrop(transfer)) return;
    const state = dock.store.getSnapshot();
    dropZone.hidden = state.rightOpen;
    if (!dropZone.hidden && !dropZone.textContent) dropZone.textContent = t("dock.dropChat");
    const target = event.target as Node;
    if (!rightAside.contains(target) && !dropZone.contains(target)) {
      delete rightAside.dataset.dropZone;
      return;
    }
    event.preventDefault();
    const rect = rightAside.getBoundingClientRect();
    rightAside.dataset.dropZone = state.rightOpen && !state.isCompactViewport &&
      event.clientX >= rect.left + rect.width*0.55 ? "right" : "center";
  });
  shell.addEventListener("dragleave",event => {
    if (!shell.contains(event.relatedTarget as Node | null)) clearSessionDrop();
  });
  shell.addEventListener("dragend",clearSessionDrop);
  shell.addEventListener("drop",event => {
    const split = rightAside.dataset.dropZone === "right";
    clearSessionDrop();
    const target = event.target as Node;
    if ((!rightAside.contains(target) && !dropZone.contains(target)) ||
        !event.dataTransfer?.types.includes("application/x-rsi-session")) return;
    event.preventDefault();
    const current = controller.store.getSnapshot();
    const item = fileTransfers.acceptDrop(current.activeSessionId,event.dataTransfer);
    if (item && typeof item !== "string" && current.sessions.some(session => session.sessionId === item.sourceSessionId)) {
      sideChat.openSession(item.sourceSessionId,item.label,{split});
    }
  });


  let rightbar: ReturnType<typeof mountPresentations> | undefined;
  let focusWasInRightbar = false;
  const onRightbarFocusIn = () => {
    focusWasInRightbar = true;
  };
  const onRightbarFocusOut = (event: FocusEvent) => {
    const next = event.relatedTarget as Node | null;
    if (next && !rightAside.contains(next)) {
      focusWasInRightbar = false;
    }
  };
  rightAside.addEventListener("focusin", onRightbarFocusIn);
  rightAside.addEventListener("focusout", onRightbarFocusOut);
  const barContent = doc.createElement("div");
  barContent.className = "rsi-dock-body rsi-rightbar";

  function releaseRightDock() {
    rightbar?.dispose();
    rightbar = undefined;
    releaseDockViews();
  }

  function recoverRightbarFocus() {
    const target =
      rightAside.querySelector<HTMLElement>('[data-action="close-inspector"]') ??
      rightAside.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]') ??
      mainArea.querySelector<HTMLElement>('textarea:not([disabled]), [contenteditable="true"], button:not([disabled])') ??
      mainArea;
    if (target === mainArea && !mainArea.hasAttribute("tabindex")) {
      mainArea.tabIndex = -1;
    }
    target.focus({preventScroll:true});
  }

  function presentInspector(state: DockLayoutState) {
    if (rightbar?.covered) {
      const header = doc.createElement("div");
      header.className = "rsi-dock-header";
      const close = inspectorClose();
      close.style.marginInlineStart = "auto";
      header.append(close);
      rightAside.replaceChildren(header, barContent);
      return;
    }
    barContent.parentElement?.replaceChildren();
    syncInspectorPanes(state);
    revealSelectedTab();
  }

  function replaceInspector() {
    const active = doc.activeElement;
    const focusLostFromRightbar =
      rightAside.contains(active) ||
      (focusWasInRightbar && (!active || active === doc.body || active === doc.documentElement));
    releaseDockViews();
    const state = dock.store.getSnapshot();
    presentInspector(state);
    if (focusLostFromRightbar) {
      recoverRightbarFocus();
    }
    if (!rightbar?.covered) {
      activateInspectorTab(state.rightTab, false);
      if (state.secondaryTab?.kind === "builtin" && state.secondaryTab.tab === "review") void controller.loadDiffReview();
    }
  }

  function renderRightDock() {
    const dockState = dock.store.getSnapshot();
    rightAside.hidden = !panelArea.hidden || (!dockState.rightOpen && !dockState.floating.length && !dockState.eagerTab);
    inspectorSize.divider.setAttribute("aria-label", t("dock.resize"));
    layoutInspector(dockState);
    renderDrawerScrim();
    releaseRightDock();
    if (rightAside.hidden) {
      if (bridge.isDesktop && !dockState.rightOpen) releaseBrowsers();
      rightAside.replaceChildren();
      return;
    }
    const hasRightbarContributions = Boolean(
      slots.contributionsFor("rightbar").length ||
      slots.contributionsFor("rightbar.session").length,
    );
    if (!nativeRequest || !hasRightbarContributions) {
      const owners = [composition.handles.rightbar];
      if (slots.activeSessionId) owners.push(composition.handles["rightbar.session"]);
      rightbar = mountPresentations(barContent, owners, valid => ({
        tabId:rightDockTabDatasetValue(dock.store.getSnapshot().rightTab),
        get width() { return rightAside.clientWidth; },
        get viewportWidth() { return window.innerWidth; },
        close() { if (valid()) toggleInspector(); },
      }), replaceInspector, recoverRightbarFocus);
    }
    presentInspector(dockState);
  }

  interface InspectorHost {
    readonly element:HTMLElement;
    readonly transient:boolean;
    outlet?:SlotOutletController;
    content?:HTMLElement;
    controls?:PaneControls;
    floating?:HTMLElement;
    custom?:boolean;
    dispose():void;
  }

  function createInspectorHost(tab:RightDockTab):InspectorHost {
    const element = doc.createElement("div");
    element.className = "rsi-dock-host";
    const tabId = rightDockTabDatasetValue(tab);
    element.dataset.dockHost = tabId;
    const host:InspectorHost = {
      element,
      get transient() {
        return !!host.custom || tab.kind === "plugin" || (tab.kind === "builtin" &&
          (tab.tab === "guide" || tab.tab === "tasks" || tab.tab === "review"));
      },
      dispose() {
        host.controls?.dispose();
        host.outlet?.dispose();
        host.controls = undefined;
        host.outlet = undefined;
      },
    };
    const owner = composition.handles["sidebar.right.pane.tab"];
    function present(layer:HTMLElement|null, restore = false) {
      if (host.content === layer || (!layer && host.content && !host.custom)) return;
      const before = host.content;
      if (before) {
        restore ||= before.contains(doc.activeElement);
        host.controls?.dispose();
        host.controls = undefined;
      }
      host.custom = !!layer;
      const layout = dock.store.getSnapshot();
      const pane = layer ?? mountNativePane(host,{...layout,rightTab:tab},controller.store.getSnapshot(),
        dockTabs!.closeBtn);
      pane.classList.add("rsi-dock-body");
      pane.setAttribute("role","tabpanel");
      if (before) before.replaceWith(pane);
      else element.append(pane);
      host.content = pane;
      if (before) {
        positionHost(tab,host,layout);
        if (!layer && !element.hidden) activateInspectorTab(tab,false);
      }
      if (restore) doc.getElementById("rsi-inspector-selected")?.focus();
    }
    if (!owner || nativeRequest) present(null);
    else {
      host.outlet = owner.mountOutlet(doc.createElement("div"), {
        visible:false, entryKey:inspectorKey(tab),instanceId:tabId,
        props:valid => ({tabId,showNative() { if (valid()) host.outlet?.show(false); }}),
        onSelection(layer,restore) { if (host.outlet) present(layer,restore); },
      });
      host.outlet.show(true);
    }
    rightAside.append(element);
    return host;
  }

  function buildFloatHeader(tab:RightDockTab) {
    const header = doc.createElement("div");
    header.className = "rsi-dock-header";
    const grip = doc.createElement("span");
    grip.className = "rsi-dock-grip";
    const title = doc.createElement("span");
    title.className = "rsi-float-title";
    const back = iconButton("float",t("dock.dockTab"),()=> dock.dockTab(tab));
    back.className = "rsi-dock-icon-btn";
    back.dataset.dockAction = "dock";
    const close = iconButton("close",t("dock.closeTab"),()=>closeInspectorTab(tab));
    close.className = "rsi-dock-icon-btn";
    header.append(grip,title,back,close);
    if (tab.kind === "terminal") {
      header.ondblclick = () => renameTerminalTitle(title, terminalTitle(tab.id).title, name => void controller.renameTerminalTab(tab.id,name));
    }
    inspectorDrag.bind(grip,event => {
      const rect = dock.store.getSnapshot().floating.find(item => item.tab === tab)!.rect;
      return move => dock.setFloatRect(tab,{...rect,x:rect.x + move.clientX - event.clientX,y:rect.y + move.clientY - event.clientY});
    });
    return header;
  }

  function positionFloat(element:HTMLElement,rect:DockFloatRect) {
    element.style.left = rect.x + "px";
    element.style.top = rect.y + "px";
    element.style.width = rect.width + "px";
    element.style.height = rect.height + "px";
  }

  function positionHost(tab:RightDockTab,host:InspectorHost,layout:DockLayoutState) {
    const {element,content} = host;
    if (!content) return;
    const primary = layout.rightOpen && tab === layout.rightTab;
    const secondary = layout.rightOpen && tab === layout.secondaryTab;
    const float = layout.floating.find(item => item.tab === tab);
    const id = primary ? "rsi-inspector-content" : secondary ? "rsi-inspector-secondary" : "";
    if (id) {
      content.id = id;
      content.setAttribute("aria-labelledby",primary ? "rsi-inspector-selected" : "rsi-inspector-secondary-selected");
    } else {
      content.removeAttribute("id");
      content.removeAttribute("aria-labelledby");
    }
    element.classList.toggle("rsi-dock-secondary",secondary);
    element.classList.toggle("is-floating",!!float);
    if (float) {
      if (!host.floating) {
        host.floating = buildFloatHeader(tab);
        element.prepend(host.floating);
      }
      const terminal = tab.kind === "terminal" ? terminalTitle(tab.id) : undefined;
      const title = terminal?.title ?? inspectorTabTitle(tab,layout,pluginTabs);
      host.floating.querySelector(".rsi-float-title")!.textContent = terminal?.badge ? terminal.badge + " · " + title : title;
      content.setAttribute("aria-label",title);
      positionFloat(element,float.rect);
    } else if (host.floating) {
      host.floating.remove();
      host.floating = undefined;
      content.removeAttribute("aria-label");
      element.removeAttribute("style");
    }
    const status = host.controls?.statusButton;
    if (status) {
      const header = primary ? dockTabs?.header : secondary ? secondaryHeader?.header : host.floating;
      if (!header) status.remove();
      else if (status.parentNode !== header) header.querySelector(".rsi-dock-fill,.rsi-float-title")?.after(status);
    }
  }

  function syncInspectorPanes(layout:DockLayoutState) {
    if (rightbar?.covered) return;
    if (!dockTabs) {
      dockTabs = buildDockHeader(layout);
      rightAside.prepend(dockTabs.header);
    } else dockTabs.update(layout);
    dockTabs.header.hidden = !layout.rightOpen;
    if (layout.rightOpen && layout.secondaryTab) {
      if (!secondaryHeader) {
        secondaryHeader = buildDockHeader(layout,true);
        splitSize.divider.setAttribute("aria-label",t("dock.resizeSplit"));
        rightAside.append(splitSize.divider,secondaryHeader.header);
      } else secondaryHeader.update(layout);
      splitSize.sync(layout.splitRatio);
    } else if (secondaryHeader) {
      secondaryHeader.dispose();
      secondaryHeader = undefined;
      splitSize.divider.remove();
      rightAside.style.gridTemplateColumns = "";
    }
    tabHosts.sync(layout);
    for (const [tab,host] of tabHosts.entries()) positionHost(tab,host,layout);
  }


  function mountNativePane(entryHost: InspectorHost, dockState: DockLayoutState, state: WorkbenchModelState,
    closeBtn: HTMLButtonElement) {
    const content = doc.createElement("div");
    if (dockState.rightTab.kind === "browser") {
      const tabId = dockState.rightTab.id;
      const meta = dockState.browserTabs.find(b => b.id === tabId);
      content.classList.add("rsi-dock-body-browser");
      let mounted = mountedBrowsers.get(tabId);
      if (!mounted) {
        const host = doc.createElement("div");
        host.className = "rsi-browser-host";
        let resolvedHandle: SidebarBrowserPaneHandle | undefined;
        let browserDisposed = false;
        let pendingFocus = false;
        let pendingUrl: string | undefined;
        const activeWorkspaceId = state.activeWorkspaceId;
        const restoreCheckpoint = meta?.target;
        const handle: SidebarBrowserPaneHandle = {
          focusAddress() {
            if (resolvedHandle) resolvedHandle.focusAddress();
            else pendingFocus = true;
          },
          loadUrl(rawInput: string) {
            if (resolvedHandle) resolvedHandle.loadUrl(rawInput);
            else pendingUrl = rawInput;
          },
          reload() { resolvedHandle?.reload(); },
          dispose() {
            browserDisposed = true;
            resolvedHandle?.dispose();
          },
        };
        void loadSidebarBrowserModule().then(({ mountSidebarBrowserPane }) => {
          if (browserDisposed || workbenchDisposed) return;
          resolvedHandle = mountSidebarBrowserPane({
            container: host,
            tabId,
            restoreCheckpoint,
            applicationOrigin: browserOrigin,
            desktop: controller.desktopBridge,
            shortcuts,
            workspace: activeWorkspaceId,
            onOpenTab: url => {
              if (activeWorkspaceId && activeWorkspaceId === controller.store.getSnapshot().activeWorkspaceId) {
                mountedBrowsers.get(dock.openBrowserTab())?.handle.loadUrl(url);
              }
            },
            onRelease: () => {
              tabHosts.release(dockState.rightTab);
              syncInspectorPanes(dock.store.getSnapshot());
            },
            onNavigate: target => {
              if (dock.navigateBrowserTab(tabId, target)) saveBrowserCheckpoints(dock.store.getSnapshot().browserTabs);
            },
          });
          if (pendingUrl !== undefined) resolvedHandle.loadUrl(pendingUrl);
          if (pendingFocus) resolvedHandle.focusAddress();
        });
        mounted = { host, handle };
        mountedBrowsers.set(tabId, mounted);
      }
      content.append(mounted.host);
      entryHost.controls = {tab:"browser",dispose() {
        if (mountedBrowsers.get(tabId) !== mounted) return;
        mounted!.handle.dispose();
        mountedBrowsers.delete(tabId);
      }};
      return content;
    }

    if (dockState.rightTab.kind === "chat") {
      entryHost.controls = {
        tab: "chat",
        dispose: sideChat.mountPane(content, dockState.rightTab.id),
      };
      return content;
    }

    if (dockState.rightTab.kind === "plugin") {
      const key = dockState.rightTab.key;
      const item = pluginTabs.get(key);
      content.dataset.slot = "sidebar.right.tab";
      content.dataset.pluginTabKey = key;
      if (item) {
        const host = doc.createElement("div");
        host.className = "rsi-plugin-dock-container";
        host.dataset.pluginId = item.pluginId;
        host.dataset.contributionId = item.id;
        content.append(host);
        entryHost.controls = {tab:"plugin",dispose:slots.mountContribution(item,host,"right-tab:"+key)};
      }
      return content;
    }

    const item = selectedDocument(dockState);
    if (item && item.type !== "file") {
      entryHost.controls = {tab:"document", ...mountHistoryDocument(content, item, controller, copyText, markdownFiles)};
      return content;
    }
    if (dockState.rightTab.kind === "terminal") {
      const key = dockState.rightTab.id;
      let pane: ReturnType<typeof import("../features/terminal/terminal-pane.ts")["mountTerminalPane"]> | undefined;
      let disposed = false;
      entryHost.controls = {
        tab:"terminal",
        get statusButton() { return pane?.statusButton; },
        sync() { pane?.sync(); },
        fit() { return pane?.fit(); },
        dispose() { disposed = true; pane?.dispose(); },
      };
      if (!state.terminalTabs.some(tab => tab.key === key)) void controller.loadTerminalTabs();
      void loadTerminalPaneModule().then(({mountTerminalPane}) => {
        if (disposed) return;
        pane = mountTerminalPane(content, controller, key);
        positionHost(dockState.rightTab,entryHost,dock.store.getSnapshot());
      });
      return content;
    }
    const activeBuiltinTab = dockState.rightTab.kind === "builtin" ? dockState.rightTab.tab : "files";
    if (activeBuiltinTab === "guide") {
      entryHost.controls = {
        tab: "guide",
        dispose: mountInspectorStart({
          entryMenu: pluginMenu,
          host: content,
          plugins: pluginTabs,
          handles: state.activeSessionId ? composition.handles : undefined,
          select: tab => selectInspectorTab(tab, true, { replaceGuide: true }),
          dismiss: () => {
            const snap = dock.store.getSnapshot();
            if (snap.openTabs.length <= 1 && snap.openTabs.every(isGuideTab)) toggleInspector();
            else closeInspectorTab({ kind: "builtin", tab: "guide" });
          },
          browserEnabled: () => browserFeatureEnabled,
          addBrowser: () => addBrowserTab({ replaceGuide: true }),
          openTerminal:newTerminal, shells:terminalShells,
          toggleWebBrowser: bridge.isDesktop ? undefined : toggleWebBrowserFeature,
        }),
      };
    } else if (activeBuiltinTab === "files") {
      const { activeSessionId: sessionId } = state;
      if (sessionId) {
        entryHost.controls = {tab:"files", ...mountFiles(content, closeBtn, sessionId, item)};
      } else {
        content.textContent = t("files.session");
      }
    } else if (activeBuiltinTab === "review") {
      renderReviewPane(content, closeBtn, state);
      entryHost.controls = {tab:"review",dispose:releaseReview};
    } else {
      const { activeSessionId: sessionId } = state;
      observationsFor(sessionId);
      tasksHost = content;
      tasksHost.append(noJobs);
      syncJobList();
      entryHost.controls = {
        tab: "tasks",
        dispose() {
          tasksHost = undefined;
          syncJobList();
          noJobs.remove();
        },
      };
    }

    return content;
  }

  function setActivityExpanded(active: boolean) {
    if (standardActions.hidden === active) return;
    const restore = active && (standardActions.contains(doc.activeElement) ||
      leftComposerActions.contains(doc.activeElement) || doc.activeElement === sessionPanel.contextMeterPill);
    // Focus or popover callbacks can synchronously unload the active control.
    leftComposerActions.hidden = standardActions.hidden = active;
    if (!active) return;
    closeComposerMenus();
    if (restore) promptInput.focus();
  }
  const activity = composition.handles["conversation.input.activity"]?.mountOutlet(activityHost, {
    focusOnRemoval: () => promptInput.focus(),
    props(valid) {
      setActivityExpanded(false);
      return {
        locked: !controller.store.getSnapshot().connected,
        onActiveChange(active: boolean) { if (valid()) setActivityExpanded(active); },
      };
    },
    onSelection(host) { if (!host) setActivityExpanded(false); },
  });
  const syncPermissionLock = mountPicker("conversation.input.permission");
  const syncModelLock = mountPicker("conversation.input.model");

  function isBlank(state: WorkbenchModelState) {
    return !trajectoryQuery && !state.entries.length && !state.inheritedEntries.length &&
      !state.liveEntries.length && state.earlierHistoryBefore === null &&
      !state.activeSessionRunning && !state.queue.items.length &&
      (!state.activeSessionId || state.historyLoaded ||
        (!!state.activeSummary?.draftKind && !(state.draft.creating && state.draft.submitting)));
  }

  const composerStack = doc.createElement("div");
  const composerBar = doc.createElement("div");
  composerStack.className = composerBar.className = "rsi-composer-slot";
  let takeover: HTMLElement | null = null;
  let customBar: HTMLElement | null = null;

  function closeComposerMenus() {
    suggestions.close();
    if (modelMenu.matches(":popover-open")) modelMenu.hidePopover();
    if (permissionPresets.menu.matches(":popover-open")) permissionPresets.menu.hidePopover();
  }

  function syncReplacement(selected: HTMLElement | null, restore: boolean) {
    if (selected) {
      closeComposerMenus();
      if (statistics.popup.matches(":popover-open")) statistics.popup.hidePopover();
      resetComposerDrop();
    }
    if (!restore) return;
    const active = takeover ?? customBar;
    const target = active
      ? active.lastElementChild?.querySelector<HTMLElement>(
        'textarea:enabled, input:enabled:not([type=hidden]), button:enabled, a[href], [tabindex="0"], [contenteditable="true"]')
      : promptInput;
    target?.focus({preventScroll:true});
  }

  const nativeBar = doc.createDocumentFragment();
  nativeBar.append(composerCard, statistics.dock, statistics.popup);
  const barOutlet = composition.handles["conversation.composer.bar"]?.mountOutlet(composerBar, {
    overlay:true, fallback:nativeBar,
    props(valid) {
      const state = controller.store.getSnapshot();
      const variant = isBlank(state) ? "hero" : "composer";
      return state.activeWorkspaceId ? {variant,occurrence:"main"} : {
        variant, occurrence:"main", disabled:true, placeholder:t("composer.chooseWorkspace"),
        onRequestWorkspace() {
          if (valid() && !takeover && customBar && panelArea.hidden) chooseDraftDirectory();
        },
      };
    },
    onSelection(host, restore) {
      customBar = host;
      syncReplacement(host, restore);
    },
  });
  const nativeStack = doc.createDocumentFragment();
  nativeStack.append(todoDock.element, inputDock, barOutlet ? composerBar : nativeBar);
  const stackOutlet = composition.handles["conversation.composer"]?.mountOutlet(composerStack, {
    overlay:true, fallback:nativeStack,
    props() {
      const state = controller.store.getSnapshot();
      const sessionId = state.activeSessionId;
      const question = state.questions[0];
      const kind = state.approvals.length ? "approval"
        : question ? question.review ? "plan-review" : "question" : undefined;
      const pendingInteraction = kind && {key:interactionKey, sessionId, kind};
      return {
        sessionId, session: {sessionId, running:state.activeSessionRunning, blank:isBlank(state)},
        pendingInteraction,
      };
    },
    onSelection(host, restore) {
      takeover = host;
      syncReplacement(host, restore);
    },
  });
  composerSeat.append(interactionZone, stackOutlet ? composerStack : nativeStack);

  const stopOwner = controller.hostOwner.subscribe(() => {
    if (controller.store.getSnapshot().approvals.length) interactions.render(true);
    preset.sync();
    updatePlanMode();
    if (modelButton.parentNode) teamMode.bind(observations);
    updatePermission();
  });
  let observedModel = controller.store.getSnapshot();
  let indexedHunks = observedModel.reviewHunks;
  inputQueue.render(observedModel.activeSessionId, observedModel.queue);
  let prevSetup = controller.setup.store.getSnapshot();
  let prevDock = dock.store.getSnapshot();

  function syncUploadControls() {
    const {files, uploading} = controller.store.getSnapshot().draft.media.getSnapshot();
    attachmentsReady = files.every(isPublished);
    const busy = String(uploading > 0);
    if (addButton.ariaBusy !== busy) addButton.ariaBusy = busy;
    updateComposer();
  }
  function renderAttachments() {
    syncUploadControls();
    attachments.update();
  }
  let unsubMedia = controller.store.getSnapshot().draft.media.subscribe(renderAttachments);
  function renderReferences() {
    suggestions.syncTokens();
    updateComposer();
  }
  let unsubReferences = controller.store.getSnapshot().draft.references.subscribe(renderReferences);
  let deferredPostTurnTimer: ReturnType<typeof setTimeout> | undefined;
  let firstEscape: {target:Element; at:number; released:boolean} | undefined;
  const unsubModel = controller.store.subscribe(() => {
    const prevModel = observedModel;
    const next = controller.store.getSnapshot();
    // Actions such as opening Review can publish a new state synchronously.
    observedModel = next;
    if (next.reviewHunks !== indexedHunks && next.reviewStatus !== "loading") {
      indexedHunks = next.reviewHunks;
      reviewView = {mode:reviewView.mode, page:1};
    }
    const sessionChanged = next.activeSessionId !== prevModel.activeSessionId;
    if (firstEscape && (sessionChanged || next.lastTerminalTurn !== prevModel.lastTerminalTurn ||
        !next.activeSessionRunning || next.approvals.length || next.questions.length || next.viewMode !== prevModel.viewMode)) {
      firstEscape = undefined;
    }
    const previousInteraction = interactionKey;
    if (next.approvals !== prevModel.approvals || next.questions !== prevModel.questions) {
      interactionKey = interactions.render();
      syncQuestionTakeover(next);
    }
    if (sessionChanged) {
      fileTransfers.cancel();
      composerCard.querySelector(".rsi-feedback-toast")?.remove();
    }
    if (next.draft !== prevModel.draft || (sessionChanged && prevModel.activeSessionId)) clearCommandView();
    if ((sessionChanged || next.draft !== prevModel.draft) && modelMenu.matches(":popover-open")) {
      modelMenu.hidePopover();
    }
    if (next.draft !== prevModel.draft) {
      updateDraftReview();
      resetComposerDrop();
      unsubMedia();
      unsubReferences();
      unsubMedia = next.draft.media.subscribe(renderAttachments);
      unsubReferences = next.draft.references.subscribe(renderReferences);
      suggestions.clearCommandClaim();
      quotePreview.showQuotes(next.draft.quotes);
      setDraft(next.draft.text);
      syncUploadControls();
      attachments.update(sessionChanged);
    }
    if (sessionChanged || next.queue !== prevModel.queue) inputQueue.render(next.activeSessionId, next.queue);
    if (!sessionChanged && (next.draft !== prevModel.draft || Boolean(next.queue.items.length) !== Boolean(prevModel.queue.items.length) ||
        next.activeSessionRunning !== prevModel.activeSessionRunning)) preset.sync();
    if (!sessionChanged && !next.activeSessionId && (next.draft !== prevModel.draft ||
        next.activeWorkspaceId !== prevModel.activeWorkspaceId)) updatePermission();
    if (sessionChanged) {
      clearTimeout(deferredPostTurnTimer);
      deferredPostTurnTimer = undefined;
      clearTimeout(deferredHeavyScrollTimer);
      deferredHeavyScrollTimer = undefined;
      extensions?.close();
      actionCards.reset();
      if (next.draft === prevModel.draft) {
        suggestions.close();
        suggestions.clearCommandClaim();
      }
      manualDisclosures.clear();
      foldRevision += 1;
      activeTelemetry = null;
      telemetryAbort?.abort();
      panelAbort?.abort();
      telemetryAbort = undefined;
      panelAbort = undefined;
      panelDetails = undefined;
      recalledSeq = undefined;
      trajectoryFilter.value = "";
      trajectoryQuery = undefined;
      // The slot switch synchronously rebinds visible controls to the new Session.
      if (frameHero) showChoices(false);
      views?.dispose();
      views = undefined;
      lineage?.show(false);
      if (agentLocation) {
        if (agentLocation.agent.sessionId !== next.activeSessionId) agentLocation = undefined;
        conversationHeading.replaceChildren();
      }
      conversationHeading.removeAttribute("title");
      showHeaderActions(undefined);
      sessionPanel.releaseSession();
      chatFlow?.show(false);
      durableRows.messages?.show();
      quotePreview.dismiss();
      releaseRightDock();
      clearChoices();
      selectedShell = undefined;
      dock.selectSession(next.activeSessionId);
      slots.setActiveSession(next.activeSessionId);
      showComposerSlots(slots.activeSessionId);
    } else if (next.connected !== prevModel.connected) {
      syncPermissionLock();
      syncModelLock();
      if (!activityHost.hidden) {
        if (activityHost.contains(doc.activeElement)) promptInput.focus();
        activity?.update();
      }
    }
    if (sessionChanged || next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
        next.connected !== prevModel.connected) refreshHint(next);
    if (frameHero && next.connected !== prevModel.connected) onboarding.showHome(next.connected);
    if (next.connected !== prevModel.connected || next.signInRequired !== prevModel.signInRequired) showConnection();
    if (
      next.workspaces !== prevModel.workspaces ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.sessions !== prevModel.sessions ||
      next.recentNext !== prevModel.recentNext || next.recentError !== prevModel.recentError || next.canArchive !== prevModel.canArchive ||
      sessionChanged
    ) {
      renderLeftSidebar(true);
    }
    if (sessionChanged) renderTopbar();
    else {
      if (next.historyLoaded !== prevModel.historyLoaded || next.connected !== prevModel.connected ||
          next.activeSummary?.draftKind !== prevModel.activeSummary?.draftKind) syncObservations(next);
      if (next.activeSessionId && (next.sessions !== prevModel.sessions || next.activeSummary !== prevModel.activeSummary)) renderConversationTitle();
      if (next.activeSessionId && (next.activeWorkspace !== prevModel.activeWorkspace || next.activeWorkspaceId !== prevModel.activeWorkspaceId)) {
        if (controller.localSessionWorkspace) void localLauncher.load();
      }
    }
    if (next.activeSessionRunning !== prevModel.activeSessionRunning) renderSubmission();
    const historyOpened = next.historyLoaded && !prevModel.historyLoaded;
    const completed = next.lastTerminalTurn && (sessionChanged || next.lastTerminalTurn !== prevModel.lastTerminalTurn);
    if (completed && !sessionChanged && !historyOpened) {
      lastTurnCompletedAt = performance.now();
      clearTimeout(deferredPostTurnTimer);
      const completedSessionId = next.activeSessionId;
      deferredPostTurnTimer = setTimeout(() => {
        deferredPostTurnTimer = undefined;
        if (workbenchDisposed || controller.store.getSnapshot().activeSessionId !== completedSessionId) return;
        if (completedSessionId) void refreshActiveTelemetry(completedSessionId);
        if (sessionPanel.hasNativeBody()) {
          void refreshPanelDetails();
          sessionPanel.refreshTools();
        }
      }, 140);
    } else {
      if (completed && next.activeSessionId) void refreshActiveTelemetry(next.activeSessionId);
      if (!sessionChanged && (historyOpened || completed) && sessionPanel.hasNativeBody()) {
        void refreshPanelDetails();
        if (!historyOpened) sessionPanel.refreshTools();
      }
    }
    if (sessionChanged || next.sessionModelSelection !== prevModel.sessionModelSelection ||
        next.sessionModelUnavailableReason !== prevModel.sessionModelUnavailableReason) {
      renderModelOptions();
    }
    if (next.lastError !== prevModel.lastError || next.signInRequired !== prevModel.signInRequired) {
      renderErrorBanner();
    }
    if (!sessionChanged && next.viewMode !== prevModel.viewMode) views?.selectNative();
    const stagePanelsChanged =
      sessionChanged || next.viewMode !== prevModel.viewMode ||
      next.activeWorkspace !== prevModel.activeWorkspace || next.workspaces !== prevModel.workspaces ||
      next.activeSessionRunning !== prevModel.activeSessionRunning ||
      next.approvals !== prevModel.approvals ||
      next.questions !== prevModel.questions ||
      next.activeSummary?.cwd !== prevModel.activeSummary?.cwd ||
      next.mountedWorkspacePlugins !== prevModel.mountedWorkspacePlugins;
    if (stagePanelsChanged) {
      syncStagePanels();
    }
    const historyControlsChanged = sessionChanged || next.viewMode !== prevModel.viewMode ||
      next.loadingEarlierHistory !== prevModel.loadingEarlierHistory || next.earlierHistoryBefore !== prevModel.earlierHistoryBefore;
    if (
      historyControlsChanged || next.historyLoaded !== prevModel.historyLoaded ||
      (!next.entries.length && Boolean(next.queue.items.length) !== Boolean(prevModel.queue.items.length)) ||
      next.activeSummary?.draftKind !== prevModel.activeSummary?.draftKind ||
      next.entries !== prevModel.entries || next.inheritedEntries !== prevModel.inheritedEntries ||
      next.liveEntries !== prevModel.liveEntries ||
      next.activeSessionRunning !== prevModel.activeSessionRunning || next.lastTerminalTurn !== prevModel.lastTerminalTurn ||
      next.workspaces !== prevModel.workspaces ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.activeWorkspace !== prevModel.activeWorkspace
    ) {
      const prepended = !sessionChanged && prevModel.loadingEarlierHistory &&
        (next.entries !== prevModel.entries || next.inheritedEntries !== prevModel.inheritedEntries) &&
        next.earlierHistoryBefore !== prevModel.earlierHistoryBefore;
      renderTranscript(prepended, historyControlsChanged);
      if (!trajectoryModPromise && codingTools && next.historyLoaded && next.entries.length >= 64) {
        setTimeout(() => {
          if (!workbenchDisposed) void loadTrajectoryViewModule();
        }, 120);
      }
      if (!sessionChanged && !prepended && prevModel.historyLoaded && next.entries.length > prevModel.entries.length &&
          !dock.store.getSnapshot().isCompactViewport) {
        for (let i = next.entries.length - 1; i >= prevModel.entries.length; i--) {
          const plan = writtenPlan(next.entries.at(i)!);
          if (plan) {
            openHistoryDocument({type:"plan", seq:plan.seq});
            break;
          }
        }
      }
    }
    if (flowSource) {
      const previous = flowSource.get();
      if (previous.entries !== flatEntries(next.entries) || previous.inheritedEntries !== next.inheritedEntries ||
          previous.liveEntries !== next.liveEntries || previous.pendingInputs !== next.queue.items ||
          previous.cwd !== sessionCwd(next)) {
        const source = flowSource;
        try {
          source.set(flowSnapshot(next));
        } catch {
          if (flowSource === source) chatFlow?.rejectCurrent();
        }
      }
    }
    if (
      sessionChanged ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.activeWorkspace?.location.kind !== prevModel.activeWorkspace?.location.kind ||
      next.liveSurfaces !== prevModel.liveSurfaces ||
      next.mountedWorkspacePlugins !== prevModel.mountedWorkspacePlugins
    ) {
      sessionSurfacesView.sync();
    }
    if (next.composerPrefill !== prevModel.composerPrefill && next.composerPrefill) {
      setDraft(next.composerPrefill.text);
      if (typeof promptInput.focus === "function") {
        promptInput.focus();
      }
    }
    if (!sessionChanged) {
      const chain = slots.contributionsFor("conversation.composer").length;
      if (chain || customBar || activeHeader === sessionHeader) {
        const blankChanged = isBlank(next) !== isBlank(prevModel);
        if (blankChanged && activeHeader === sessionHeader) scopedHeader?.update();
        if (customBar && (blankChanged || !!next.activeWorkspaceId !== !!prevModel.activeWorkspaceId)) barOutlet?.update();
        if (chain && (blankChanged || next.activeSessionRunning !== prevModel.activeSessionRunning ||
            previousInteraction !== interactionKey)) stackOutlet?.update();
      }
    }
    const dockSnapshot = dock.store.getSnapshot();
    const reviewTab = dockSnapshot.openTabs.find(tab => tab.kind === "builtin" && tab.tab === "review");
    const reviewHost = reviewTab && tabHosts.get(reviewTab);
    if (historyOpened && reviewHost && !reviewHost.custom) void controller.loadDiffReview();
    if (!sessionChanged && (next.connected !== prevModel.connected || historyOpened)) {
      for (const [,host] of tabHosts.entries()) host.controls?.syncFiles?.();
    }
    const reviewChanged = next.reviewStatus !== prevModel.reviewStatus || next.reviewFiles !== prevModel.reviewFiles ||
      next.reviewFile !== prevModel.reviewFile || next.reviewHunks !== prevModel.reviewHunks;
    if (next.reviewPage !== prevModel.reviewPage || next.reviewStatus !== prevModel.reviewStatus || next.reviewTurn !== prevModel.reviewTurn) {
      const before = prevModel.reviewTurn ?? prevModel.reviewPage?.turn;
      const after = next.reviewTurn ?? next.reviewPage?.turn;
      for (const card of transcript.querySelectorAll<HTMLElement>(".rsi-changed-files")) {
        if (card.dataset.turnId === before || card.dataset.turnId === after) showComparisonCounts(card, next);
      }
      for (const button of transcript.querySelectorAll<HTMLElement>(".rsi-turn-changes")) {
        if (button.dataset.turnId === before || button.dataset.turnId === after) updateTurnComparison(button, next);
      }
    }
    const workspaceChanged = bridge.isDesktop && next.activeWorkspaceId !== prevModel.activeWorkspaceId;
    if (workspaceChanged) releaseBrowsers();
    if (sessionChanged || workspaceChanged) {
      renderRightDock();
    } else if (reviewChanged && reviewHost?.content && !reviewHost.custom && dockTabs) {
      renderReviewPane(reviewHost.content,dockTabs.closeBtn,next);
    }
    if (next.terminalCatalog !== prevModel.terminalCatalog || next.terminalTabs !== prevModel.terminalTabs ||
        next.activeTerminalKey !== prevModel.activeTerminalKey) {
      if (!sessionChanged && (next.terminalTabs.length !== prevModel.terminalTabs.length ||
          next.terminalCatalog !== prevModel.terminalCatalog)) {
        const opened = next.terminalTabs.find(tab => tab.key === next.activeTerminalKey && tab.agentControlled &&
          !prevModel.terminalTabs.some(other => other.key === tab.key));
        dock.syncTerminalTabs(next.terminalTabs.map(tab => tab.key),opened?.key);
      }
      const layout = dock.store.getSnapshot();
      if (next.terminalTabs !== prevModel.terminalTabs && next.terminalTabs.length === prevModel.terminalTabs.length) {
        dockTabs?.update(layout);
        secondaryHeader?.update(layout);
      }
      for (const [tab,host] of tabHosts.entries()) if (tab.kind === "terminal") {
        host.controls?.sync?.();
        if (host.floating) positionHost(tab,host,layout);
      }
    }
  });

  const unsubSetup = controller.setup.store.subscribe(() => {
    const nextSetup = controller.setup.store.getSnapshot();
    if (nextSetup.allowed !== prevSetup.allowed) {
      quota.refresh(nextSetup.allowed);
      syncPresetSettings();
      preset.sync();
      sessionSurfacesView.sync();
    }
    if (
      nextSetup.allowed !== prevSetup.allowed ||
      nextSetup.configuredModels !== prevSetup.configuredModels ||
      nextSetup.modelDisplayNames !== prevSetup.modelDisplayNames ||
      nextSetup.latestDescription !== prevSetup.latestDescription ||
      nextSetup.defaultModel !== prevSetup.defaultModel ||
      nextSetup.defaultReasoningEffort !== prevSetup.defaultReasoningEffort
    ) {
      renderModelOptions();
    }
    if (nextSetup.defaultPermission !== prevSetup.defaultPermission) {
      updatePermission();
    }
    settingsDialog.rerender("models");
    prevSetup = nextSetup;
  });

  const unsubDock = dock.store.subscribe(() => {
    const previous = prevDock;
    const next = prevDock = dock.store.getSnapshot();
    const compactChanged = next.isCompactViewport !== previous.isCompactViewport;
    const sidebarChanged = next.leftOpen !== previous.leftOpen || next.sidebarMode !== previous.sidebarMode;
    const primaryChanged = next.rightOpen !== previous.rightOpen || next.rightTab !== previous.rightTab;
    const tabsChanged = next.openTabs !== previous.openTabs || next.browserTabs !== previous.browserTabs ||
      next.chatTabs !== previous.chatTabs || next.documents !== previous.documents;
    if (sidebarChanged || compactChanged || next.rightOpen !== previous.rightOpen) syncColumns();
    if (sidebarChanged) renderLeftSidebar();
    else if (compactChanged) renderDrawerScrim();
    if (primaryChanged || tabsChanged) clearChoices();
    if (compactChanged || next.rightOpen !== previous.rightOpen) syncHeaderEdges(next);
    if (slots.activeSessionId !== observedModel.activeSessionId) return;
    if (next.chatTabs !== previous.chatTabs) {
      for (const chat of previous.chatTabs) {
        if (!next.chatTabs.some(item => item.id === chat.id)) realSideChat?.release(chat.id);
      }
    }

    const hidden = !panelArea.hidden || (!next.rightOpen && !next.floating.length && !next.eagerTab);
    if (hidden !== rightAside.hidden || (!hidden && !dockTabs && !rightbar?.covered)) {
      renderRightDock();
      return;
    }
    if (hidden || rightbar?.covered) return;
    const splitChanged = next.secondaryTab !== previous.secondaryTab;
    const floatChanged = next.floating !== previous.floating;
    if (primaryChanged || splitChanged || compactChanged || next.fullscreen !== previous.fullscreen) {
      inspectorDrag.cancel();
      renderDrawerScrim();
      layoutInspector(next);
    }
    if (tabsChanged || primaryChanged || splitChanged || compactChanged || next.guidePinned !== previous.guidePinned ||
        next.fullscreen !== previous.fullscreen || next.eagerTab !== previous.eagerTab ||
        (floatChanged && next.floating.length !== previous.floating.length)) {
      const existing = primaryHost();
      syncInspectorPanes(next);
      const doc = next.documents !== previous.documents && selectedDocument(next);
      if (existing && doc && doc.type === "file" && doc !== selectedDocument(previous)) {
        void existing.controls?.openFile?.(doc);
      }
      if (primaryChanged || splitChanged) revealSelectedTab();
      if (splitChanged && next.secondaryTab?.kind === "builtin" && next.secondaryTab.tab === "review") {
        void controller.loadDiffReview();
      }
    } else if (floatChanged) {
      for (const {tab,rect} of next.floating) {
        const host = tabHosts.get(tab);
        if (host) positionFloat(host.element,rect);
      }
    }
    if (next.splitRatio !== previous.splitRatio && next.secondaryTab) splitSize.sync(next.splitRatio);
  });


  const unsubLocale = localeStore.subscribe(() => {
    desktopMenu?.localize();
    quota.refresh(controller.setup.store.getSnapshot().allowed);
    for (const button of [sidebarToggle, railToggle, headerNavigation]) {
      if (!button) continue;
      button.title = t("nav.toggle");
      button.setAttribute("aria-label", button.title);
    }
    localizeShortcutButtons();
    leftAside.setAttribute("aria-label", t("nav.primaryNavigation"));
    rightAside.setAttribute("aria-label", t("nav.workspaceInspector"));
    attachments.localize();
    updateJobCount();
    readingWidth.refreshLabels();
    turnOutline.refreshLabels();
    suggestions.refreshLabels();
    quotePreview.refreshLabels();
    permissionPresets.refreshLabels();
    imageLightbox.refreshLabels();
    removeRemoteSettings();
    removeRemoteSettings = registerLazyRemoteSettings();
    syncPresetSettings();
    preset.sync();
    panels.localize();
    toolbar?.localize();
    if (workspaceBrowser.root.isConnected) workspaceBrowser.render();
    renderLeftSidebar();
    renderTopbar();
    renderComposerLabels();
    updatePlanMode();
    goalBar.localize();
    updateTodos();
    inputQueue.render(observedModel.activeSessionId, observedModel.queue);
    teamMode.render();
    renderModelOptions();
    renderErrorBanner();
    renderTranscript();
    sessionSurfacesView.sync();
    interactions.render(true);
    if (customBar && !observedModel.activeWorkspaceId) barOutlet?.update();
    renderRightDock();
    syncStagePanels();
    syncStatistics();
    settingsDialog.rerender();
  });

  const unsubTheme = bindSystemThemeListener(doc, controller.preferences.store, () => {
    syncPreviewTheme(rightAside);
    sessionSurfacesView.sync();
  });

  readPluginTabs();
  const unsubInspectorSlots = slots.subscribe("sidebar.right.tab", () => {
    const before = new Map(pluginTabs);
    readPluginTabs();
    clearChoices();
    for (const [tab] of tabHosts.entries()) {
      if (tab.kind === "plugin" && before.get(tab.key) !== pluginTabs.get(tab.key)) tabHosts.release(tab);
      else if (isGuideTab(tab)) tabHosts.release(tab);
    }
    dock.reconcilePluginTabs(pluginTabs);
    if (dockTabs) syncInspectorPanes(dock.store.getSnapshot());
  });

  const unsubBridge = bridge.bindLifecycle();

  const unsubKey = (() => {
    if (typeof window === "undefined") return () => {};
    const desktopAndWebWinMac = (desktopCombo: string, webCombo: string) => ({
      "desktop:macos": desktopCombo,
      "desktop:windows": desktopCombo,
      "desktop:linux": desktopCombo,
      "web:macos": webCombo,
      "web:windows": webCombo,
    });
    if (bridge.isDesktop) {
      if (shortcuts.platform !== "macos") {
        const activeBrowser = () => {
          const {rightOpen, rightTab} = dock.store.getSnapshot();
          if (rightOpen && panelArea.hidden && rightTab.kind === "browser") return mountedBrowsers.get(rightTab.id)?.handle;
        };
        shortcuts.register({
          id:"close-page", label:() => t("shortcuts.close-page"), combo:"Mod+KeyW", allowInInput:true,
          handler:() => {
            const {rightOpen, rightTab} = dock.store.getSnapshot();
            if (rightOpen && panelArea.hidden) {
              if (rightTab.kind === "terminal") return closeInspectorTab(rightTab);
              if (rightTab.kind === "browser") return closeAndForgetBrowserTab(rightTab.id);
              if (rightTab.kind === "document") return dock.closeDocument(rightTab.id);
            }
            void bridge.invoke({kind:"close_window"});
          },
        });
        for (const [id, combo, method] of [
          ["focus-browser-address", "Mod+KeyL", "focusAddress"],
          ["reload-browser-page", "Mod+KeyR", "reload"],
        ] as const) {
          shortcuts.register({
            id, combo, label:() => t("shortcuts." + id), allowInInput:true,
            available:() => Boolean(activeBrowser()),
            handler:() => activeBrowser()?.[method](),
          });
        }
      }
      const canAdjust = (event: KeyboardEvent) => controller.setup.store.getSnapshot().allowed &&
        Boolean(controller.preferences.store.getSnapshot().version) &&
        !(event.target instanceof Element && event.target.closest("[data-terminal-pane]"));
      for (const [id, combo, delta] of [
        ["increase-font-size", "Mod+Equal", 1], ["decrease-font-size", "Mod+Minus", -1],
        ["reset-font-size", "Mod+Digit0", 0],
      ] as const) {
        shortcuts.register({
          id, combo, group: "application", label: () => t("shortcuts." + id),
          fixed: delta === 1 ? "also-shifted" : "exact",
          dialogs: ["shortcuts", "settings"], allowInInput: true,
          available: canAdjust,
          handler: () => { void controller.preferences.adjustFontSizes(delta); },
        });
      }
    }
    shortcuts.register({
      id: "keyboard-shortcuts",
      group: "application",
      label: () => t("shortcuts.open"),
      defaults: {
        "desktop:macos": "Mod+Slash",
        "desktop:windows": "Mod+Slash",
        "desktop:linux": "Mod+Slash",
        "web:macos": "Mod+Slash",
        "web:windows": "Mod+Slash",
        "web:linux": "Mod+Slash",
      },
      allowInInput: true,
      dialogs: ["shortcuts", "settings"],
      button: shortcutButton,
      handler: toggleShortcuts,
    });
    shortcuts.register({
      id: "new-session",
      group: "application",
      label: () => t("nav.newSession"),
      defaults: desktopAndWebWinMac("Mod+KeyN", "Mod+Alt+KeyN"),
      allowInInput: true,
      button: newBtn,
      handler: startSession,
    });
    shortcuts.register({
      id: "sidebar.left.toggle",
      group: "application",
      label: () => t("shortcuts.left"),
      alias: () => t("shortcuts.leftAlias"),
      defaults: desktopAndWebWinMac("Mod+KeyB", "Mod+Alt+KeyB"),
      allowInInput: true,
      handler: toggleNavigation,
    });
    shortcuts.register({
      id: "search-history",
      group: "application",
      label: () => t("history.title"),
      defaults: desktopAndWebWinMac("Mod+KeyK", "Mod+Alt+KeyK"),
      allowInInput: true,
      button: searchBtn,
      handler: searchConversations,
    });
    shortcuts.register({
      id: "add-workspace",
      group: "application",
      label: () => t("workspace.add"),
      defaults: desktopAndWebWinMac("Mod+KeyO", "Mod+Alt+KeyO"),
      allowInInput: true,
      button: workspaceAdd.add,
      handler: workspaceAdd.open,
    });
    shortcuts.register({
      id: "rename-session",
      group: "application",
      label: () => t("rename.title"),
      defaults: desktopAndWebWinMac("Mod+Alt+KeyG", "Mod+Alt+KeyG"),
      allowInInput: true,
      handler: renameActiveSession,
    });
    shortcuts.register({
      id: "fork-session",
      group: "application",
      label: () => t("fork.title"),
      defaults: desktopAndWebWinMac("Mod+Alt+KeyF", "Mod+Shift+KeyF"),
      allowInInput: true,
      handler: () => { void controller.forkLatestTurn(); },
    });
    shortcuts.register({
      id: "archive-session",
      group: "application",
      label: () => t("archive.title"),
      defaults: desktopAndWebWinMac("Mod+Shift+KeyA", "Mod+Alt+KeyA"),
      allowInInput: true,
      handler: () => {
        const target = activeSummary();
        if (panelArea.hidden && target && target.draftKind !== "local" && controller.store.getSnapshot().canArchive) void archive(target);
        else controller.store.setState(s => ({...s, lastError:t("archive.unavailable")}));
      },
    });
    shortcuts.register({
      id: "open-settings",
      button: settingsSlot.button,
      group: "application",
      label: () => t("shortcuts.settings"),
      defaults: desktopAndWebWinMac("Mod+Comma", "Mod+Comma"),
      allowInInput: true,
      dialogs: ["settings"],
      handler: (_event, dialog) => { if (dialog) settingsDialog.close(); else openSettings(); },
    });
    shortcuts.register({
      id: "open-locally",
      group: "application",
      label: () => t("openIn.locally"),
      alias: () => t("openIn.alias"),
      defaults: desktopAndWebWinMac("Mod+Alt+KeyO", "Mod+Shift+KeyO"),
      allowInInput: true,
      available: () => panelArea.hidden === true,
      handler: openLocalSessionWorkspace,
    });
    shortcuts.register({
      id: "sidebar.right.toggle",
      group: "application",
      label: () => t("shortcuts.right"),
      alias: () => t("shortcuts.rightAlias"),
      defaults: desktopAndWebWinMac("Mod+Alt+KeyB", "Mod+Shift+KeyB"),
      allowInInput: true,
      handler: () => { if (panelArea.hidden) toggleInspector(); },
    });
    shortcuts.register({
      id:"terminal.new", group:"application", label:() => t("terminal.newTab"),
      defaults:desktopAndWebWinMac("Ctrl+Backquote","Ctrl+Backquote"),
      allowInInput:true, available:() => panelArea.hidden === true,
      handler:() => void newTerminal(),
    });
    shortcuts.register({
      id: "new-browser-tab",
      group: "application",
      label: () => t("shortcuts.new-browser-tab"),
      defaults: SIDEBAR_BROWSER_SHORTCUT_DEFAULTS,
      allowInInput: true,
      handler: () => {
        if (!panelArea.hidden || !browserFeatureEnabled) return;
        addBrowserTab();
      },
    });
    for (const [id,label,handler] of [
      ["pane.split","dock.split",dock.toggleSplit],
      ["pane.fullscreen.toggle","dock.fullscreen",dock.toggleFullscreen],
    ] as const) {
      shortcuts.register({
        id,label:() => t(label), allowInInput:true,
        available:() => panelArea.hidden && dock.store.getSnapshot().rightOpen && !dock.store.getSnapshot().isCompactViewport,
        handler,
      });
    }
    shortcuts.register({
      id:"escape.focus", label:() => t("shortcuts.focusComposer"),
      combo:"Escape", fixed:"exact", allowInInput:true,
      available:event => !event.target && panelArea.hidden === true,
      handler:() => promptInput.focus({preventScroll:true}),
    });
    shortcuts.register({
      id: "find.open",
      group: "application",
      label: () => t("files.find"),
      alias: () => t("files.navigator"),
      defaults: desktopAndWebWinMac("Mod+KeyP", "Mod+Alt+KeyP"),
      allowInInput: true,
      handler: () => {
        if (!panelArea.hidden) return;
        if (!controller.store.getSnapshot().activeSessionId) {
          controller.store.setState(s => ({...s, lastError:t("files.session")}));
          return;
        }
        if (!primaryHost()?.controls?.focusFiles) openNativeInspector("files");
        primaryHost()?.controls?.focusFiles?.();
      },
    });
    shortcuts.register({
      id: "send-prompt",
      group: "input",
      order: 1,
      label: () => t("shortcuts.send"),
      combo: "Mod+Enter",
      fixed: "exact",
      target: promptInput,
      handler: event => {
        const accelerated = shortcuts.recorded(event) === "Mod+Enter" &&
          controller.preferences.store.getSnapshot().web.submit_key === "enter" &&
          controller.store.getSnapshot().activeSessionRunning;
        submitPrompt(accelerated);
      },
    });
    shortcuts.register({
      id: "fixed.newline",
      group: "input",
      order: 2,
      label: () => t("shortcuts.newline"),
      combo: "Shift+Enter",
      fixed: "exact",
    });
    shortcuts.register({
      id: "fixed.slash",
      group: "input",
      order: 3,
      label: () => t("shortcuts.slashCmd"),
      fixed: "exact",
      fixedKeys: ["/"],
    });
    shortcuts.register({
      id: "fixed.mention",
      group: "input",
      order: 4,
      label: () => t("shortcuts.mention"),
      fixed: "exact",
      fixedKeys: ["@"],
    });
    shortcuts.register({
      id: "response.stop",
      group: "input",
      order: 99,
      label: () => t("shortcuts.stopResponse"),
      fixed: "exact",
      fixedKeys: ["Esc", "Esc"],
    });
    shortcuts.register({
      id: "fixed.move",
      group: "menus",
      order: 1,
      label: () => t("shortcuts.menuMove"),
      fixed: "exact",
      fixedKeys: ["↑", "↓"],
    });
    shortcuts.register({
      id: "fixed.select",
      group: "menus",
      order: 2,
      label: () => t("shortcuts.menuSelect"),
      fixed: "exact",
      fixedKeys: ["Enter"],
    });
    shortcuts.register({
      id: "close-modal",
      group: "menus",
      order: 3,
      label: () => t("shortcuts.menuDismiss"),
      combo: "Escape",
      fixed: "exact",
      fixedKeys: ["Esc"],
      allowInInput: true,
      handler: () => {
        if (historySearch) return historySearch.dismiss();
        if (!drawerScrim.hidden) closeDrawer();
        else if (!panelArea.hidden) showConversation(true);
        else sessionPanel.dismissOverlay();
      },
    });
    const onResize = () => {
      const previous = dock.store.getSnapshot();
      dock.syncViewportWidth(window.innerWidth, window.innerHeight);
      if (dock.store.getSnapshot() === previous) syncColumns();
      if (!rightAside.hidden) revealSelectedTab();
      const focused = doc.activeElement;
      if (focused && leftAside.contains(focused)) focused.scrollIntoView({block:"nearest"});
    };
    const resetKeys = () => {
      firstEscape = undefined;
      shortcuts.releaseKey();
    };
    const startComposition = (event: CompositionEvent) => {
      resetKeys();
      compositionTarget = event.target;
      if (compositionTarget === promptInput) refreshHint();
    };
    const endComposition = () => {
      const prompt = compositionTarget === promptInput;
      compositionTarget = null;
      compositionEnded = true;
      if (prompt) refreshHint();
    };
    const release = () => { compositionEnded = false; };
    const reset = () => {
      resetKeys();
      if (compositionTarget) endComposition();
      release();
    };
    const onKey = (ev: KeyboardEvent) => {
      const previousEscape = firstEscape;
      firstEscape = undefined;
      const guarded = isCompositionKey(ev);
      release();
      if (guarded || ev.defaultPrevented || ev.repeat || ev.getModifierState("AltGraph")) return;
      const target = ev.target instanceof Element ? ev.target : null;
      if (
        (target === promptInput || target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) &&
        !ev.ctrlKey &&
        !ev.metaKey &&
        !ev.altKey &&
        ev.key.length === 1 &&
        !shortcuts.hasPendingChord
      ) {
        return;
      }
      if (modelMenu.matches(":popover-open") || target?.closest(":popover-open")) return;
      if (target === doc.body && doc.querySelector("dialog:modal")) return;
      const dialog = target?.closest("dialog[open]");
      if (dialog) {
        if (dialog.matches(".rsi-modal")) {
          if (!shortcuts.handleKeyDown(ev, "settings")) settingsDialog.handleKeyDown(ev);
        } else if (dialog.closest(".rsi-shortcuts")) shortcuts.handleKeyDown(ev, "shortcuts");
        return;
      }
      if (suggestions.keyDown(ev)) return;
      if (ev.key === "Escape" && !ev.ctrlKey && !ev.metaKey && !ev.altKey && !ev.shiftKey && target
          && (composerCard.contains(target) || transcript.contains(target))
          && !historySearch && drawerScrim.hidden && panelArea.hidden
          && (sessionPanel.getLayoutMode() !== "overlay" || sessionPanel.panel.hidden)) {
        const state = controller.store.getSnapshot();
        if (state.activeSessionRunning && state.activeSessionId && !state.approvals.length && !state.questions.length) {
          ev.preventDefault();
          if (previousEscape?.released && previousEscape.target === target && ev.timeStamp - previousEscape.at <= 500) {
            void controller.cancelActiveTurn();
          } else firstEscape = {target,at:ev.timeStamp,released:false};
          return;
        }
      }
      if (target === promptInput && (ev.key === "ArrowUp" || ev.key === "ArrowDown") &&
          !ev.shiftKey && !ev.altKey && !ev.ctrlKey && !ev.metaKey && recallPrompt(ev.key === "ArrowUp")) {
        ev.preventDefault();
        return;
      }
      if (shortcuts.handleKeyDown(ev)) return;
      if (target === promptInput && ev.key === "Enter" && !ev.shiftKey && !ev.altKey && !ev.ctrlKey &&
          !ev.metaKey && controller.preferences.store.getSnapshot().web.submit_key === "enter") {
        ev.preventDefault();
        submitPrompt(false);
        return;
      }
      if (target === promptInput && ev.code === "KeyZ") {
        const chord = shortcuts.recorded(ev);
        if ((chord === "Mod+KeyZ" || chord === "Mod+Shift+KeyZ") &&
            doc.execCommand(ev.shiftKey ? "redo" : "undo")) ev.preventDefault();
      }
    };
    const listeners = new AbortController();
    const options = { signal: listeners.signal };
    bindInputModality(doc, listeners.signal);
    window.addEventListener("compositionstart", startComposition, { ...options, capture: true });
    window.addEventListener("compositionend", endComposition, { ...options, capture: true });
    // A keyless composition can commit after compositionend without any keyup.
    window.addEventListener("input", event => {
      if (compositionEnded && !(event as InputEvent).isComposing) release();
    }, { ...options, capture: true });
    window.addEventListener("keyup", event => {
      release();
      shortcuts.releaseKey(event);
      if (firstEscape && event.key === "Escape") firstEscape.released = true;
    }, { ...options, capture: true });
    window.addEventListener("pointerdown", resetKeys, { ...options, capture: true });
    window.addEventListener("focusout", resetKeys, { ...options, capture: true });
    window.addEventListener("blur", reset, options);
    window.addEventListener("keydown", onKey, options);
    localizeShortcutButtons();
    shortcuts.connect(listeners.signal);
    window.addEventListener("resize", onResize, options);
    return () => listeners.abort();
  })();

  syncColumns();
  renderLeftSidebar();
  setDraft(controller.store.getSnapshot().draft.text);
  syncReadingVisibility();
  renderTopbar();
  renderComposerLabels();
  renderModelOptions();
  syncUploadControls();
  showComposerSlots(slots.activeSessionId);
  renderErrorBanner();
  syncStagePanels();
  renderTranscript(false, true);
  sessionSurfacesView.sync();
  renderRightDock();

  return {
    controller,
    slots,
    dock,
    bridge,
    dispose() {
      clearTimeout(connectionDelay);
      clearTimeout(railSlideTimer);
      doc.title = t("app.title");
      clearChoices();
      inspectorDrag.cancel();
      logoutConfirmation?.remove();
      stopReading();
      doc.defaultView?.removeEventListener("focus", scheduleReading);
      doc.removeEventListener("visibilitychange", scheduleReading);
      doc.removeEventListener("close", scheduleReading, true);
      scrollBody.removeEventListener("scroll", updateScrollPosition);
      seatSize.disconnect();
      if (readDelayTimer !== undefined) clearTimeout(readDelayTimer);
      if (readFrame !== undefined) cancelAnimationFrame(readFrame);
      if (turnScrollRaf !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(turnScrollRaf);
        turnScrollRaf = null;
      }
      telemetryAbort?.abort();
      panelAbort?.abort();
      extensions?.close();
      clocks.dispose();
      trajectory?.dispose();
      inheritedHistory?.rows.dispose();
      durableRows.dispose();
      historySearch?.dispose();
      showDirectory(false);
      toolbar?.dispose();
      workspaceBrowser.dispose();
      readingWidth.dispose();
      interactions.dispose();
      sessionPanel.dispose();
      turnOutline.dispose();
      clearCommandView();
      quotePreview.dispose();
      modelActions.dispose();
      searchableModelPicker.dispose();
      permissionPresets.dispose();
      imageLightbox.dispose();
      preset.dispose();
      suggestions.dispose();
      settingsDialog.close();
      settingsSlot.dispose();
      onboarding.dispose();
      removePluginSettingsLink();
      removeConversationMenu();
      removePresetSettings?.();
      sideChat.close();
      actionCards.reset();
      removeRemoteSettings();
      removeGeneralSettings?.();
      unsubComposer();
      unsubDisplay();
      workbenchDisposed = true;
      clearTimeout(deferredPostTurnTimer);
      deferredPostTurnTimer = undefined;
      clearTimeout(deferredHeavyScrollTimer);
      deferredHeavyScrollTimer = undefined;
      unsubReferences();
      quota.dismiss();
      activePanel?.dispose();
      root.querySelector<HTMLDialogElement>("dialog.rsi-feedback[open]")?.close();
      root.querySelector<HTMLDialogElement>("dialog.rsi-shortcuts[open]")?.close();
      unsubscribeObservations?.();
      observations?.dispose();
      observations = undefined;
      jobList?.dispose();
      jobList = undefined;
      planSlot?.dispose();
      inputQueue.dispose();
      goalBar.dispose();
      teamMode.dispose();
      views?.dispose();
      views = undefined;
      lineage?.show(false);
      showHeaderActions(undefined);
      releasePresetLabel();
      showInputDock(undefined);
      statistics.dispose();
      localLauncher.dispose();
      releaseRightDock();
      rightAside.removeEventListener("focusin", onRightbarFocusIn);
      rightAside.removeEventListener("focusout", onRightbarFocusOut);
      releaseBrowsers();
      fileTransfers.cancel();
      unsubInspectorSlots();
      sessionSurfacesView.dispose();
      showComposerSlots(undefined);
      showFooterSlots(undefined);
      switcher.sync(false);
      showHeroOptions(undefined);
      showOverlay(undefined);
      panels.setLayout(undefined);
      panels.dispose();
      unsubKey();
      unsubTitlebarDrag?.();
      unsubNativeFileDrop();
      fileDrop.dispose();
      unsubBridge();
      unsubTheme();
      unsubLocale();
      unsubDock();
      unsubLocalLauncher();
      unsubSetup();
      unsubModel();
      stopOwner();
      unsubMedia();
      composition.dispose();
      controller.dispose();
    },
  };
}
