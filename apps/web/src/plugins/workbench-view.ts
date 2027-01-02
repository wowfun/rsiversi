import {fitUserBubble} from "../features/conversation/user-bubble-fit.ts";
import {rowImages} from "../features/conversation/inline-images.ts";
import { documentKey } from "../models/document-editor.ts";
import { allowClose } from "../features/files/code-editor.ts";
import {createDraftInput} from "../features/composer/draft-editor.ts";
import type { PluginDestination } from "../kernel/module-loader.ts";
import { createdTask, scheduleCard } from "../features/conversation/schedule-card.ts";
import type { ScheduleLink } from "../models/schedule.ts";
import { appendEntry, flatEntries, type EntryList } from "../models/conversation-entries.ts";
import type { LedgerEntry } from "../features/conversation/trajectory-request.ts";
import type { createTrajectoryView } from "../features/conversation/trajectory-view.ts";
import { buttonTip } from "../primitives/button-tip.ts";
import { copyButton } from "../primitives/copy-button.ts";
import { createUsageControls } from "../features/conversation/usage-controls.ts";
import { workspacePathHex } from "../features/files/file-path.ts";
import { createFileActions, fileMentions, renderPresentedFiles, type PresentedFilesView } from "../features/conversation/presented-files.ts";
import { mountPresentations } from "./presentations.ts";
import { createPanelDetails } from "../features/conversation/panel-activity.ts";
import { changedFilesCard, showComparisonCounts, showTotals } from "../features/conversation/changed-files-card.ts";
import { createTodoDock, previousTodos } from "../features/composer/todo-dock.ts";
import { mountHistoryDocument, planCard, writtenPlan, type OpenHistory } from "../features/conversation/plan-view.ts";
import { createTabHostPool } from "../kernel/tab-host.ts";
import { createInspectorTabs, inspectorKey, inspectorTabTitle, mountInspectorStart, renameTerminalTitle } from "./inspector-tabs.ts";
import { createInteractionCards, focusInteraction, interactionTakesComposer } from "./interaction-cards.ts";
import { createSettingsLauncher, settingsOnboarding } from "./settings-launcher.ts";
import { singleRootSlot } from "./single-root-slot.ts";
import { createDesktopMenu } from "./desktop-menu.ts";
import { workspaceSwitcher } from "./workspace-switcher.ts";
import { agentPresetPicker, mountPresetLabel } from "./agent-preset-picker.ts";
import { createReadingWidthController } from "../features/conversation/reading-width.ts";
import { createMessageSlots, focusCopy, releaseGallery, releaseMessage, releaseUser, type MessageRow } from "../features/conversation/message-slots.ts";
import { entryMenu, registerConversationMenu } from "../features/entry-menu.ts";
import { createConversationViews } from "../features/conversation/views.ts";
import { runningStatus, stopButton, syncStopPermission } from "../features/conversation/running-status.ts";
import { renderNotice } from "../features/conversation/recorded-notice.ts";
import { agentBreadcrumb } from "../features/conversation/session-activity.ts";
import type { createSideChat } from "../features/conversation/side-chat.ts";
import { createToolDisclosure } from "../features/conversation/tool-output.ts";
import { branchable, type SessionMetrics } from "../models/usage.ts";
import { createSessionPanel } from "../features/conversation/session-panel.ts";
import {
  assembleConversationTurns,
  focusedStep,
  entryDisplayText,
  projectFoldedChatItems,
  type AssembledTurn,
  type FoldedChatItem,
  type TurnTail,
  type FoldingPolicy,
} from "../features/conversation/process-folding.ts";
import { syncTurnOutcome, workDisclosures } from "../features/conversation/work-disclosure.ts";
import { createTurnOutlineRail } from "../features/conversation/turn-outline.ts";
import { createImageLightbox } from "../features/conversation/image-lightbox.ts";
import { createRichComposer, type CommandClaim } from "../features/composer/rich-composer.ts";
import { formatMention, mentionPath } from "../features/composer/mentions.ts";
import {
  createQuotePreviewController,
  renderUserContent,
} from "../features/composer/quote-preview.ts";
import { createModelMenu, mountModelLabel } from "../features/composer/model-selection.ts";
import { showConfirmation } from "../features/composer/confirmation.ts";
import { createPermissionConfirmationHost } from "../features/composer/confirmation.ts";
import { createPermissionPresets } from "../features/composer/permission-presets.ts";
import { createWorkspaceBrowser, findSidebarControl, type WorkspaceViewOptions } from "./workspace-browser.ts";
import { sidebarPanels, mountPluginPanel, type PluginPanel } from "./sidebar-panels.ts";
import { createActionCards } from "./action-cards.ts";
import { slotList } from "./slot-list.ts";
import { createTeamMode } from "../features/composer/team-mode.ts";
import { hasUnsettled } from "../models/input-queue.ts";
import { inboxRows } from "../features/conversation/inbox-rows.ts";
import { createInputQueue } from "./input-queue.ts";
import { createGoalBar } from "./goal-bar.ts";
import { createBackgroundJobs } from "./background-jobs.ts";
import { observeSession, type AgentLocation, type SessionObservations, type SessionPanelDetails } from "../models/session-observations.ts";
import type { ReviewView } from "./review-lines.ts";
import { createFileTransferManager } from "../features/files/file-drag.ts";
import { saveFilePicker } from "../features/files/file-actions.ts";
import {
  isSidebarBrowserEnabled,
  parseBrowserAddress,
  type BrowserAddressResult,
  SIDEBAR_BROWSER_SHORTCUT_DEFAULTS,
  writeWebSidebarBrowserEnabled,
} from "../features/sidebar-browser/url.ts";
import {
  loadBrowserCheckpoints,
  saveBrowserCheckpoints,
} from "../features/sidebar-browser/navigation.ts";
import { createHistorySearch } from "./history-search.ts";
import { createAttachmentRow, installFileDrop, installFilePaste } from "./attachment-row.ts";
import { createQuotaNotice } from "./quota-notice.ts";
import { createArchiveAction } from "./archive-session.ts";
import { conversationTitle } from "../models/navigation.ts";
import { createUserPathRuns } from "../features/conversation/path-presence.ts";
import { createLocalLauncher } from "../features/open-in-app/open-in-app.ts";
import { createContextMenu } from "../primitives/context-menu.ts";
import { bindSidebarMenu } from "../primitives/menu-navigation.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { bindInputModality } from "../primitives/input-modality.ts";
import { fileOptionStart } from "../primitives/path-label.ts";
import { bindFloatGrip, createPanelDrag, createSplitDivider, createWidthDivider } from "../primitives/inspector-divider.ts";
import { createVirtualList, listEnd, nearListEnd, type VirtualListUpdateOptions } from "../primitives/virtual-list.ts";
import { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import {
  RIGHTBAR_DEFAULT_RATIO,
  RIGHTBAR_MIN,
  SIDEBAR_COLLAPSED,
  SIDEBAR_MIN,
  maxSidebarWidth,
  createDockStore,
  isGuideTab,
  isTabClosable,
  maxInspectorWidth,
  pluginDockKey,
  primaryTabs,
  type DockFloatRect,
  rightDockTabDatasetValue,
  rightDockTabEquals,
  selectedDocument,
  type DockLayoutState,
  type WorkspaceFileSelection,
  type RightDockTab,
  type BuiltinRightDockTab,
} from "../kernel/dockkit.ts";
import { deviceLocale, localeStore, setLocale, t, type LocaleCode } from "../kernel/i18n.ts";
import { ShortcutRegistry } from "../kernel/shortcuts.ts";
import type { SandboxFramePool } from "../kernel/plugin-sandbox-host.ts";
import { SlotRegistry, type RegisteredSlotContribution, type SlotName, type SlotOutletController } from "../kernel/slots.ts";
import { openWorkspacePicker, workspaceHeaderActions } from "./workspace-picker.ts";
import { openEditWorkspace, openDeleteWorkspace } from "./workspace-dialogs.ts";
import { openRenameSession } from "./rename-session.ts";
import { openServiceExtensions } from "./service-extensions.ts";

let filesModule: typeof import("./workspace-files.ts") | undefined;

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
  WorkbenchController, hasPendingInteraction, terminalPane,
  isPublished, referencesReady,
  type ConversationEntry,
  type ReviewChangedFile,
  type WorkbenchModelState,
  type WorkspaceItem,
  canReference,
} from "../models/session-store.ts";
import { modelDisplayName, modelRouteKey, type ModelRefWire } from "../models/setup-store.ts";
import { readSidebarWidth, saveSidebarWidth, submitDelivery } from "../models/client-preferences.ts";
import type { PublishedFileRef } from "../kernel/streaming-upload.ts";
import { reasoningBlock } from "./reasoning-body.ts";
import { needsSettledMarkdown, renderSafeMarkdown, streamMarkdown } from "./markdown.ts";
import { messageFeedbackActions, openFeedback } from "./message-feedback.ts";
import { transcriptClocks } from "./message-clock.ts";
import type { SessionSurfacesCoordinator } from "./session-surfaces-view.ts";
import { renderHistoricalSurfaceEntry } from "./standard-view.ts";
import { serviceIndicators } from "./service-status.ts";
import { createSettingsDialogController, lazySection } from "./settings-view.ts";
import { lazyView } from "./lazy-view.ts";
import { installWorkbenchComposition } from "./core-factories.ts";

const firstControlSelector = 'button:enabled, a[href], input:enabled, [tabindex="0"]';
const openSessionSurfaces = lazyView(() => import("./session-surfaces-view.ts"));
const openPluginWorkspace = lazyView(() => import("./plugin-workspace.ts"));
const openScheduleWorkspace = lazyView(() => import("./schedule-workspace.ts"));
const openShortcutEditor = lazyView(() => import("./keyboard-shortcuts.ts"));

type PanelContent = {dispose(): void; navigate?(target: PluginDestination, signal?: AbortSignal): void};

export interface MountedWorkbench {
  openSettings(section: string): void;
  openPlugins(target: PluginDestination, signal?: AbortSignal): void;
  controller: WorkbenchController;
  slots: SlotRegistry;
  dock: ReturnType<typeof createDockStore>;
  bridge: DesktopBridgeClient;
  dispose(): void;
}

export function syncWorkbenchLocale(controller: WorkbenchController) {
  const locale = controller.preferences.store.getSnapshot().locale ?? deviceLocale;
  if (locale === "en" && controller.store.getSnapshot().languageUnavailable) {
    controller.store.setState(s => ({...s, languageUnavailable:false}));
  }
  return setLocale(locale, () => {
    controller.store.setState(s => ({...s, languageUnavailable:true}));
  });
}

export function mountWorkbenchApp(
  root: HTMLElement,
  options?: {
    controller?: WorkbenchController;
    slots?: SlotRegistry;
    bridge?: DesktopBridgeClient;
    desktopHello?: Promise<unknown>;
    sandboxWin?: Window & typeof globalThis;
    sandboxPool?: SandboxFramePool;
    sandboxInitTimeoutMs?: number;
  },
): MountedWorkbench {
  const doc = root.ownerDocument;
  const boot = doc.documentElement.dataset.rsiPreferences;
  const controller = options?.controller ?? new WorkbenchController(undefined, boot ? JSON.parse(boot) : undefined);
  void syncWorkbenchLocale(controller);
  const slots = options?.slots ?? new SlotRegistry();
  const composition = installWorkbenchComposition(slots);
  function controls(name: SlotName, fallback: HTMLElement) {
    const host = doc.createElement("div");
    host.className = "rsi-contributed-controls";
    composition.handles[name]?.mountOutlet(host, {focusOnRemoval: () => fallback.focus()});
    return host;
  }
  const bridge = options?.bridge ?? new DesktopBridgeClient();
  const copyText = (text: string) => bridge.copyText(text);
  controller.attachDesktopBridge(bridge);
  slots.setActiveSession(controller.store.getSnapshot().activeSessionId);
  const browserOrigin = typeof location !== "undefined" ? location.origin : undefined;
  let browserFeatureEnabled = isSidebarBrowserEnabled(bridge.isDesktop);
  let codingTools = controller.preferences.store.getSnapshot().coding_tools !== false;
  let cardsEnabled = controller.preferences.store.getSnapshot().action_cards_enabled !== false;
  const fileTransfers = createFileTransferManager(doc.defaultView!);

  const shortcuts = new ShortcutRegistry({ runtime: bridge.isDesktop ? "desktop" : "web" });
  const windowMenu = shortcuts.profile === "desktop:windows" || shortcuts.profile === "desktop:linux";
  const dock = createDockStore(typeof window !== "undefined" ? window.innerWidth : 1440, windowMenu);
  dock.selectSession(slots.activeSessionId);
  if (browserFeatureEnabled) dock.resetBrowserTabs(loadBrowserCheckpoints(browserOrigin));

  let settingsOpener: "configure-models" | "model-options" | "open-settings" | "application-menu" | HTMLElement = "open-settings";

  const shell = doc.createElement("div");
  shell.className = windowMenu ? "rsi-workbench has-window-menu" : "rsi-workbench";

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
  let activePanel: (PanelContent & {opener: HTMLButtonElement}) | undefined;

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
      if (leftAside.dataset.animating === "expand") finishNavigation();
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
  shell.dataset.shellOverlay = "";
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
    if (!state.activeSessionId) return;
    return state.sessions.find(item => item.sessionId === state.activeSessionId) ??
      (state.activeSummary?.sessionId === state.activeSessionId ? state.activeSummary : undefined);
  }
  function renameSession(id: string) {
    openRenameSession(shell, controller, id, isCompositionKey);
  }
  function renameActiveSession() {
    const {activeSessionId} = controller.store.getSnapshot();
    if (!activeSessionId || activeSummary()?.draftKind || !panelArea.hidden) {
      controller.store.setState(s => ({...s, lastError: t("rename.unavailable")}));
      return;
    }
    renameSession(activeSessionId);
  }

  let agentLocation: AgentLocation | undefined;
  function openAgent(location: AgentLocation) {
    const {agent} = location;
    agentLocation = location;
    void controller.selectSession(agent.sessionId);
  }

  function syncDocumentTitle(summary = panelArea.hidden ? activeSummary() : undefined, label?: string) {
    const name = t("app.title");
    const title = panelArea.hidden && summary?.title && !summary.draftKind
      ? (label ?? conversationTitle(summary.title)) + " — " + name : name;
    if (doc.title !== title) doc.title = title;
  }

  function renderConversationTitle() {
    const summary = activeSummary();
    const title = conversationTitle(summary?.title ?? null, summary?.draftKind);
    syncDocumentTitle(summary, title);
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
  const clocks = transcriptClocks(shell);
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

  let trajectoryModule: typeof import("../features/conversation/trajectory-view.ts") | undefined;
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

  let expanded = false;
  const promptInput = createDraftInput(doc, slots, composition.handles["conversation.input.reference.icon"]);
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
  const labelSlot = composition.handles["conversation.input.model.label"];
  let modelActions: ReturnType<typeof createModelMenu> | undefined;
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
    (origin, title, pane, focusTarget) => modelActions!.openBuiltinPane(origin, title, pane, focusTarget),
  );
  modelButton.append(icon(doc, "models"), teamMode.indicator, teamMode.badge, modelLabel, icon(doc, "chevron-down"));
  modelButton.dataset.action = "model-options";
  modelButton.popoverTargetElement = modelMenu;

  let captionSlot: SlotOutletController | undefined;
  let captionRoute: ModelRefWire | null = null;
  let captionText = "";

  function showModelLabel(text: string, selected: ModelRefWire | null) {
    const route = labelSlot && slots.activeSessionId ? selected : null;
    if (captionText === text && captionRoute?.deployment === route?.deployment &&
        captionRoute?.model === route?.model) return;
    captionSlot?.dispose();
    captionRoute = route;
    captionText = text;
    captionSlot = route && labelSlot
      ? mountModelLabel(labelSlot, modelCaption, route, "trigger", true, text) : undefined;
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

  const inputQueue = createInputQueue(doc, controller.mux,
    region => slots.register({pluginId:"workbench", id:"queue", slot:"conversation.input.dock", order:10,
      render(host) { host.append(region); }}),
    () => promptInput.focus(),
    (target, text) => {
      const draft = controller.rescueQueueDraft(target, text);
      if (draft !== undefined) setDraft(draft);
    },
  );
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
  const service = serviceIndicators(controller, leftAside, settingsSlot.element, errorBanner, focusMain, button => {
    settingsOpener = button;
    settingsDialog.open("general", "#rsi-desktop-update");
  });
  const pluginTabs = new Map<string, RegisteredSlotContribution>();
  const readPluginTabs = () => {
    pluginTabs.clear();
    for (const item of slots.contributionsFor("sidebar.right.tab")) {
      const key = pluginDockKey(item.pluginId, item.id);
      if (!pluginTabs.has(key)) pluginTabs.set(key, item);
    }
  };
  const confirmations = createPermissionConfirmationHost(doc, controller.setup,
    () => openPlugins({kind:"item", id:"auto-review"}), composition.handles["permission.confirmation.content"]);
  const permissionPresets = createPermissionPresets(doc, controller, updateComposer, confirmations);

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

  const stopBtn = stopButton(doc);
  stopBtn.dataset.action = "stop-turn";
  stopBtn.hidden = true;
  stopBtn.addEventListener("click", () => {
    if (stopBtn.ariaDisabled !== "true") void controller.cancelActiveTurn();
  });

  const sendBtn = doc.createElement("button");
  sendBtn.type = "button";
  sendBtn.className = "rsi-composer-icon rsi-send";
  sendBtn.append(icon(doc, "arrow-up"));
  sendBtn.dataset.action = "send-prompt";

  const alternateSend = doc.createElement("button");
  alternateSend.type = "button";
  alternateSend.className = "rsi-btn-ghost rsi-alternate-send";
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
    followLatest();
    transcript.focus({preventScroll:true});
  };

  let imageLightbox: ReturnType<typeof createImageLightbox> | undefined;
  function showImage(src: string, alt: string) {
    const opener = doc.activeElement;
    const fallback = opener?.closest(".rsi-file-card")?.querySelector<HTMLButtonElement>(".rsi-chip-remove")
      ?? opener?.closest(".rsi-message-images")?.parentElement?.querySelector<HTMLButtonElement>(".rsi-copy-message");
    (imageLightbox ??= createImageLightbox(doc)).open(src, alt, fallback);
  }
  shell.addEventListener("click", event => {
    const trigger = event.target instanceof Element
      ? event.target.closest<HTMLElement>('[data-action="open-lightbox"]')
      : null;
    const image = trigger?.querySelector("img");
    if (image) showImage(image.src, image.alt);
  });
  shell.addEventListener("error", event => {
    const image = event.target;
    if (image instanceof HTMLImageElement && image.closest(".rsi-message-images")) {
      controller.discardFailedPreview(image.src);
    }
  }, true);

  let activeTelemetry: SessionMetrics | null = null;
  let panelDetails: SessionPanelDetails | undefined;
  let runningSubagents: number | undefined;
  let resumePanelDetails = false;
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
    onWidthChange(available, reading) {
      sessionPanel.resize(available, reading);
      turnOutline.update(lastDurableTurns, readingWidth.getColumnWidth(), displayedChat !== null);
      scheduleActiveTurn();
    },
  });

  let realSideChat: ReturnType<typeof createSideChat> | undefined;
  async function ensureSideChat() {
    const {createSideChat} = await import("../features/conversation/side-chat.ts");
    if (workbenchDisposed) return;
    return realSideChat ??= createSideChat(
      controller, slots, dock, composition.handles["sidebar.chat.conversation"], text => {
        quotePreview.addQuote(text);
        if (dock.store.getSnapshot().isCompactViewport) dock.toggleRight();
        promptInput.focus();
      }, bindArchiveComposer, clocks.append,
    );
  }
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
      dock.closeChatTabs(id);
    },
  };
  const sessionPanel = createSessionPanel({
    doc,
    slots,
    panelSlots: composition.handles,
    editWorkspace, copyText, resolveFolderReveal,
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
      if (!open) {
        resumePanelDetails = controller.store.getSnapshot().viewMode !== "chat" && !panelAbort;
        panelAbort?.abort();
        panelAbort = undefined;
      } else if (!resumePanelDetails || !panelDetails) {
        void refreshPanelDetails();
      }
    },
    readTeamTasks: controller.readTeamTasks.bind(controller),
    readMcpSummary: signal => controller.readMcpSummary(signal),
  });

  const statistics = createUsageControls(doc, slots);
  const transcriptArea = doc.createElement("div");
  transcriptArea.className = "rsi-transcript-area";
  const userTextRenderer = composition.userText;
  const turnOutline = createTurnOutlineRail({
    doc,
    view: () => controller.primaryView,
    promptPrefix: userTextRenderer.prefix,
    stage: transcriptArea,
    onJumpToTurn(turn) {
      durableRows.scrollToKey(turn.anchorEntryId, "start") ?? durableRows.scrollToKey(`fold:${turn.turnKey}`, "start");
    },
  });

  let turnScrollRaf: number | null = null;
  const syncActiveTurnFromScroll = () => {
    if (!turnOutline.nav.offsetWidth) return;
    if (toBottom.hidden) {
      turnOutline.setActiveTurn(lastDurableTurns.length);
      return;
    }
    const row = durableRows.itemAtViewportOffset(24);
    if (row && "kind" in row) turnOutline.setActiveTurn(row.turnNumber);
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
  let chatEnd = -1;
  let liveDetailEnd = -1;
  function setFollowing(atEnd: boolean) {
    const changed = toBottom.hidden !== atEnd;
    if (changed) toBottom.hidden = atEnd;
    if (changed || !atEnd) scheduleActiveTurn();
  }
  function followLatest() {
    scrollBody.scrollTop = scrollBody.scrollHeight;
    chatEnd = scrollBody.scrollTop;
    setFollowing(true);
  }
  function updateScrollPosition() {
    // Our scroll event may arrive after the next fragment has already enlarged the transcript.
    if (displayedChat === null) return;
    setFollowing(nearListEnd(scrollBody, chatEnd));
    scheduleReading();
  }
  scrollBody.addEventListener("scroll", updateScrollPosition, {passive:true});

  const quotePreview = createQuotePreviewController({
    doc,
    stage: transcriptArea,
    input: promptInput,
    scrollPort: scrollBody,
    transcript,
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
  rightComposerActions.append(standardActions, activityHost, stopBtn, alternateSend, sendBtn);
  composerControls.append(leftComposerActions, rightComposerActions);
  composerCard.addEventListener("click", event => {
    if (event.target === composerCard || event.target === composerControls) {
      promptInput.focus({preventScroll:true});
    }
  });

  let recalledSeq: number | undefined;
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
    if (id === "rsi.permission.select") {
      permissionPresets.button.click();
      return Promise.resolve(false);
    }
    const owner = composition.handles["conversation.chat.commandview"];
    const mode = id === "rsi.team.mode" && typeof argument === "boolean"
      ? {icon:"team", label:argument ? "team.enabled" : "team.disabled"} as const
      : id === "rsi.plan-policy.command"
        ? {icon:"edit-sm", label:argument === "off" ? "composer.planOff" : "composer.planOn"} as const
        : undefined;
    if (!owner || (!mode && !slots.contributionsFor(owner.name).some(item => item.key === name))) {
      return controller.executeSessionCommand(id, argument, revision, files);
    }
    const pending = {};
    commandView = pending;
    return controller.executeSessionCommand(id, argument, revision, files, (target, outcome) => {
      if (commandView !== pending || slots.activeSessionId !== target || flowSource ||
        transcript.hidden || controller.store.getSnapshot().viewMode !== "chat") return;
      const host = doc.createElement("div");
      transcript.append(host);
      const dismiss = () => {
        if (commandView !== pending) return;
        clearCommandView();
        promptInput.focus({preventScroll:true});
      };
      const outlet = owner.mountOutlet(host, {
        entryKey:name,
        focusOnRemoval: () => promptInput.focus({preventScroll:true}),
        mountFallback:mode ? element => {
          if (slots.activeSessionId !== target) return;
          const row = doc.createElement("div");
          row.className = "rsi-mode-receipt";
          row.setAttribute("role", "status");
          const label = doc.createElement("span");
          label.textContent = t(mode.label);
          const close = iconButton("close", t("card.dismiss"), dismiss);
          close.className = "rsi-btn-ghost";
          row.append(icon(doc, mode.icon), label, close);
          element.append(row);
          const stop = localeStore.subscribe(() => {
            label.textContent = t(mode.label);
            close.title = t("card.dismiss");
            close.ariaLabel = close.title;
          });
          return () => {
            stop();
            close.removeEventListener("click", dismiss);
          };
        } : undefined,
        props:valid => ({
          node:{id, name, outcome},
          dismiss() { if (valid()) dismiss(); },
        }),
        onSelection(layer) { if (!layer && !mode && commandView === pending) clearCommandView(); },
      });
      if (commandView === pending) {
        commandView.outlet = outlet;
        if (!displayedChat && !composerSeat.classList.contains("is-inline")) host.scrollIntoView({block:"nearest"});
      } else {
        outlet.dispose();
        host.remove();
      }
    });
  }
  function edited(edit = promptInput.readEdit(), state = controller.store.getSnapshot()) {
    recalledSeq = undefined;
    state.draft.text = edit.text;
    updateComposer(state);
    return edit;
  }
  const canRunSessionCommands = () => controller.hostOwner.getSnapshot() === true;
  const suggestions = createRichComposer({
    doc,
    input: promptInput,
    list: autocompleteBox,
    launcher: addButton,
    viewport: conversationBody,
    lookupFiles: (query, {signal}) => controller.completeFileReferenceItems(query, signal),
    getSessionDirectory: () => controller.store.getSnapshot(),
    lookupCommands: signal => controller.listSessionCommands(controller.store.getSnapshot().activeSessionId, signal),
    lookupSkills: signal => controller.listSessionSkills(controller.store.getSnapshot().activeSessionId, signal),
    getStagedReferences: () => controller.store.getSnapshot().draft.references.getSnapshot(),
    onCaptureSessionReference: (sessionId, title) => controller.captureSessionReference(sessionId, title),
    onRemoveStagedReference: ref => controller.removeStagedReference(ref),
    canRunSessionCommands,
    canOpenPicker(name) {
      const button = name === "model" ? modelButton : permissionPresets.button;
      return !standardActions.hidden && button.isConnected && !button.hidden && !button.disabled;
    },
    onExecuteBuiltinCommand: builtin => {
      if (!nativeComposerActive()) return;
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
          controller.attachFiles(picker.files!);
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
    const key = guidance === "session" ? "composer.placeholder" : guidance;
    const placeholder = text || (key && t(key));
    const description = text || null;
    if (promptInput.ariaPlaceholder === placeholder && promptInput.ariaDescription === description) return;
    if (!text && (key === "composer.blank" || key === "composer.placeholder")) {
      promptInput.dataset.compactHint = t("composer.compactHint");
    } else {
      delete promptInput.dataset.compactHint;
    }
    promptInput.ariaPlaceholder = placeholder;
    promptInput.ariaDescription = description;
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
    if (expanded && !text) setExpanded(false);
    promptInput.toggleAttribute("data-empty", !text && !blocked);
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
  let sendAction: string | undefined;
  function updateComposer(state = controller.store.getSnapshot(), refreshLabels = false) {
    const {files} = state.draft.media.getSnapshot();
    const refs = state.draft.references.getSnapshot();
    const hasQuotes = state.draft.quotes.length > 0;
    const claim = suggestions.getCommandClaim();
    syncHint(state, Boolean(files.length || claim));
    const text = state.draft.text.trim();
    const feedback = text === "/feedback";
    const readOnlyCommand = !!claim && !canRunSessionCommands();
    const disabled = readOnlyCommand || state.draft.selectingPermission || !attachmentsReady
      || (!!state.activeSummary?.archived && !claim && !feedback)
      || submittingCommand !== undefined && submittingCommand === claim
      || !referencesReady(refs)
      || (!files.length && !refs.length && !hasQuotes && !claim && !text);
    if (sendBtn.disabled !== disabled) sendBtn.disabled = disabled;
    const hidden = !state.activeSessionRunning || disabled || !!claim || feedback;
    const action = readOnlyCommand ? "composer.commandOwner" : hidden ? "composer.send"
      : submitDelivery(controller.preferences.store.getSnapshot().web, true, false) === "steer"
        ? "settings.steer" : "settings.queue";
    if (sendAction === action && !refreshLabels) return;
    sendAction = action;
    alternateSend.hidden = hidden;
    sendBtn.title = t(action);
    if (!hidden) {
      const steer = action === "settings.steer";
      alternateSend.textContent = t(steer ? "composer.queue" : "composer.steer");
      alternateSend.title = t(steer ? "settings.queue" : "settings.steer");
      alternateSend.setAttribute("aria-label", alternateSend.title);
    }
    sendBtn.setAttribute("aria-label", sendBtn.title);
  }

  const planStrip = doc.createElement("div");
  planStrip.className = "rsi-plan-mode";
  const planLabel = doc.createElement("span");
  const leavePlan = doc.createElement("button");
  leavePlan.type = "button";
  leavePlan.className = "rsi-plan-chip";
  const planButtonLabel = doc.createTextNode("");
  leavePlan.append(icon(doc, "edit-sm"), icon(doc, "close"), planButtonLabel);
  planStrip.append(planLabel, leavePlan);
  const planOutlet = doc.createElement("div");
  composerControls.insertBefore(planOutlet, rightComposerActions);
  const planSlot = composition.handles["conversation.input.plan"]?.mountOutlet(planOutlet, {fallback:planStrip});
  if (planSlot) planSlot.show(false);
  else { planOutlet.append(planStrip); planOutlet.hidden = true; }
  const attachments = createAttachmentRow(controller, promptInput, composition.handles["conversation.input.attachments"]);
  const resizePrompt = doc.createElement("button");
  resizePrompt.className = "rsi-composer-resize-btn";
  resizePrompt.type = "button";
  resizePrompt.hidden = true;
  function setExpanded(value:boolean) {
    expanded = value;
    composerCard.toggleAttribute("data-composer-expanded",value);
    resizePrompt.title = resizePrompt.ariaLabel = t(value ? "composer.collapse" : "composer.expand");
    resizePrompt.setAttribute("aria-expanded",String(value));
    resizePrompt.replaceChildren(icon(doc,value ? "minimize" : "maximize"));
    promptInput.enterKeyHint = !value && controller.preferences.store.getSnapshot().web.submit_key === "enter" ? "send" : "enter";
  }
  resizePrompt.onclick = () => {
    setExpanded(!expanded);
    promptInput.focus({preventScroll:true});
  };
  promptInput.setPrefix(suggestions.tokenBar,quotePreview.quoteStrip);
  composerCard.append(
    controls("conversation.input.overlay", promptInput),
    attachments.element,
    autocompleteBox,
    promptInput,
    resizePrompt,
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
  function aboveSeat(target:Element | null) {
    return commandView?.outlet?.element.contains(target) ||
      (!displayedChat && target?.matches(".rsi-blank-choices :is(.rsi-workspace-chip, .rsi-preset-trigger)"));
  }
  scrollBody.addEventListener("focusin", event => {
    const target = event.target as Element;
    const inline = composerSeat.classList.contains("is-inline") && composerSeat.contains(target);
    if ((inline || aboveSeat(target)) && !target.matches(":active")) {
      target.scrollIntoView({block:target === promptInput ? "start" : "nearest"});
    }
  });
  transcriptArea.append(sessionPanel.panel, toBottom);
  conversationBody.append(scrollBody, transcriptArea, readingWidth.leftHandle, readingWidth.rightHandle);
  let composerHeight = 0, viewportHeight = 0;
  const seatSize = new doc.defaultView!.ResizeObserver(entries => {
    let seatChanged = false;
    let pane: ResizeObserverEntry | undefined;
    for (const entry of entries) {
      if (entry.target === transcript) continue;
      if (entry.target === promptInput) {
        promptInput.resize(entry.borderBoxSize[0]!);
        const canExpand = expanded || entry.contentRect.height >= 3 * parseFloat(getComputedStyle(promptInput).lineHeight);
        if (resizePrompt.hidden === canExpand) {
          resizePrompt.hidden = !canExpand;
          composerCard.toggleAttribute("data-composer-expandable",canExpand);
        }
        if (entries.length === 1) return;
        continue;
      }
      seatChanged = true;
      const { blockSize } = entry.borderBoxSize[0]!;
      if (entry.target === composerSeat) composerHeight = blockSize;
      else {
        viewportHeight = blockSize;
        pane = entry;
      }
    }
    const previousEnd = displayedChat ? chatEnd : liveDetailEnd;
    const following = !flowSource && (previousEnd >= 0
      ? !transcript.hidden && nearListEnd(scrollBody, previousEnd)
      : displayedChat && (durableRows.isVirtualized() ? durableRows.isPinnedToEnd() : toBottom.hidden));
    liveDetailEnd = -1;
    const pinned = viewportHeight - composerHeight >= 44;
    const focused = (seatChanged && !pinned) || (following && composerHeight > viewportHeight) ? doc.activeElement : null;
    const reveal = focused && composerSeat.contains(focused) ? focused : null;
    if (following && !reveal) followLatest();
    else if (displayedChat && !flowSource) chatEnd = listEnd(scrollBody);
    if (pane) {
      readingWidth.resize(Math.round(pane.borderBoxSize[0]!.inlineSize), Math.round(pane.contentBoxSize[0]!.inlineSize));
    }
    if (seatChanged) {
      composerSeat.classList.toggle("is-inline", !pinned);
      const inset = pinned ? composerHeight + "px" : "0px";
      transcriptArea.style.bottom = inset;
      scrollBody.style.scrollPaddingBottom = inset;
    }
    // Only the new inline layout gives the focused control its actual scroll offset.
    if (reveal) reveal.scrollIntoView({block:"start", inline:"nearest"});
    else if (seatChanged && aboveSeat(doc.activeElement)) {
      doc.activeElement?.scrollIntoView({block:"nearest"});
    }
  });
  seatSize.observe(transcript, {box:"border-box"});
  seatSize.observe(scrollBody);
  seatSize.observe(composerSeat, {box:"border-box"});
  seatSize.observe(promptInput, {box:"border-box"});
  function syncStatistics() {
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
  mainArea.append(replacement, topbar, errorBanner, heroFrame ? frame : conversationBody);

  function sessionCwd(state: WorkbenchModelState) {
    return state.activeSummary?.cwd || state.activeWorkspace?.path;
  }
  function syncStagePanels() {
    const state = controller.store.getSnapshot();
    const waitingForInput = hasPendingInteraction(state);
    runningSubagents = state.activeSessionId ? controller.attention.get(state.activeSessionId)?.running_subagents : undefined;
    sessionPanel.update({
      sessionId: !transcript.hidden && (state.activeWorkspace || state.historyLoaded) ? state.activeSessionId : null,
      viewMode: state.viewMode,
      cwd: sessionCwd(state),
      workspace: state.workspaces.find(ws => ws.id === state.activeWorkspaceId),
      location: state.activeWorkspace?.location,
      workspacePluginCount: state.mountedWorkspacePlugins.length,
      activeSessionRunning: state.activeSessionRunning && !waitingForInput,
      runningSubagents,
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

  let sessionSurfaces: SessionSurfacesCoordinator | undefined;
  let loadingSurfaces = false;
  function hasLiveSurfaces() {
    const {liveSurfaces, mountedWorkspacePlugins} = controller.store.getSnapshot();
    return liveSurfaces.length > 0 || mountedWorkspacePlugins.length > 0;
  }
  function syncSessionSurfaces() {
    if (sessionSurfaces) return sessionSurfaces.sync();
    if (loadingSurfaces || !hasLiveSurfaces()) return;
    loadingSurfaces = true;
    openSessionSurfaces(({createSessionSurfacesCoordinator}) => {
      loadingSurfaces = false;
      if (workbenchDisposed || !hasLiveSurfaces()) return;
      sessionSurfaces = createSessionSurfacesCoordinator({
        doc, win: options?.sandboxWin, stripRoot: surfaceStrip, controller, slots, dock, bridge,
        sandboxPool: options?.sandboxPool, sandboxInitTimeoutMs: options?.sandboxInitTimeoutMs,
      });
      sessionSurfaces.sync();
    }, () => {
      loadingSurfaces = false;
      if (workbenchDisposed || !hasLiveSurfaces()) return;
      controller.store.setState(s => ({...s, lastError:t("nav.panelLoadFailed", {name:t("nav.plugins")})}));
    });
  }

  const setDraft = (value: string) => {
    suggestions.close();
    promptInput.value = value;
    edited(promptInput.readEdit(true));
    suggestions.syncTokens();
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
    promptInput.setRangeText(`${prefix}${mentions.join(" ")} `, cur.length, cur.length);
    promptInput.dispatchEvent(new Event("input", { bubbles: true }));
    promptInput.focus();
  };

  const nativeComposerActive = () => !composerCard.hidden && !takeover && !customBar;
  const composerAddressable = () =>
    nativeComposerActive() && composerCard.isConnected &&
    panelArea.hidden &&
    drawerScrim.hidden && !root.querySelector('dialog[open], [aria-modal="true"]:not([hidden])');

  const fileDrop = installFileDrop(shell, composerAddressable, files => controller.attachFiles(files),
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
  installFilePaste(promptInput, controller, composerAddressable);
  function commitInput(event:InputEvent|CompositionEvent) {
    const state = controller.store.getSnapshot();
    return edited(promptInput.readInput(state.draft.text,event),state);
  }
  function replayDraft(redo:boolean, nativeChange=false) {
    const state = controller.store.getSnapshot();
    const edit = promptInput.replay(state.draft.text,redo,nativeChange);
    if (!edit) return;
    suggestions.close();
    edited(edit,state);
  }
  promptInput.addEventListener("beforeinput", event => {
    if (event.cancelable && (event.inputType === "historyUndo" || event.inputType === "historyRedo")) {
      if (event.isComposing || compositionTarget === promptInput) return;
      event.preventDefault();
      replayDraft(event.inputType === "historyRedo");
    }
  });
  promptInput.addEventListener("input", event => {
    const {inputType, isComposing, data} = event as InputEvent;
    if (isComposing || compositionTarget === promptInput || (inputType === "insertCompositionText" && data === "")) return;
    if (inputType === "historyUndo" || inputType === "historyRedo") return replayDraft(inputType === "historyRedo",true);
    void suggestions.refresh(commitInput(event as InputEvent));
  });
  promptInput.addEventListener("compositionend", event => {
    const edit = commitInput(event);
    if (event.data && doc.activeElement === promptInput) void suggestions.refresh(edit);
  });
  function recallPrompt(older: boolean): boolean {
    const {activeSessionId, draft, entries} = controller.store.getSnapshot();
    const value = promptInput.value;
    if (!activeSessionId || draft.submitting || (recalledSeq === undefined && (value !== "" || !older))) return false;
    const selection = promptInput.selection();
    if (selection.start !== value.length || selection.end !== value.length) return false;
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
    promptInput.setRangeText(text,0,value.length);
    edited(promptInput.readEdit(true));
    suggestions.close();
    recalledSeq = seq;
    return true;
  }
  function submitPrompt(alternate: boolean) {
    if (sendBtn.disabled || !nativeComposerActive()) return;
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
      switcher.button.click();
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

  let previousTranscriptMode: "chat" | "trajectory" | undefined;
  let previousTranscriptLocale: LocaleCode | undefined;
  const emptyPlaceholderEl = doc.createElement("div");
  emptyPlaceholderEl.className = "rsi-empty-state";
  const emptyHeading = doc.createElement("h2");
  const logo = () => {
    const mark = doc.createElement("span");
    mark.className = "rsi-default-logo";
    mark.ariaHidden = "true";
    return mark;
  };
  const heroMark = singleRootSlot(composition.handles, "conversation.hero.brand.mark", doc.createElement("span"), logo(), {size:34});
  const sidebarMark = singleRootSlot(composition.handles, "sidebar.brand.mark", doc.createElement("span"), logo(), {size:24});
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
  const {run:archive, runWorkspace:archiveWorkspace, dismissNotice, bindArchiveComposer} = createArchiveAction(shell, controller, slots, composition);
  const localLauncher = createLocalLauncher(root, controller.mux);
  function openInCommands(path: string, dismiss?: () => void) {
    const {apps, busy} = localLauncher.state.getSnapshot();
    return apps.map(app => ({
      id: `open-in:${app.id}`, label: app.label, disabled: busy,
      onSelect: () => {
        dismiss?.();
        void localLauncher.launch(path, app, true).then(notice => {
          if (notice) controller.store.setState(s => ({...s, lastError:t(notice, {app: app.label})}));
        });
      },
    }));
  }
  async function revealFolder(path: string) {
    const errorKey = await localLauncher.launch(path);
    if (errorKey) controller.store.setState(s => ({ ...s, lastError: t(errorKey) }));
  }
  async function resolveFolderReveal() {
    await localLauncher.load();
    return localLauncher.state.getSnapshot().apps.some(app => app.category === "file_manager")
      ? revealFolder : undefined;
  }
  function editWorkspace(ws: WorkspaceItem) {
    openEditWorkspace(shell, controller, ws, isCompositionKey,
      pickFolder => openWorkspacePicker(shell, controller, {location:ws.location, sshName:ws.sshName, pickFolder}, bridge, slots,
        composition.handles["workspace.picker.directoryFlow"], t("workspace.addFolder")));
  }
  const workspaceBrowser = createWorkspaceBrowser(doc, controller, navigateToConversation, archive,
    () => Boolean(panelArea.hidden), slots, composition.handles,
    renameSession,
    {
      fileTransfers,
      openIn: async path => {
        await localLauncher.load();
        return openInCommands(path);
      },
      editWorkspace,
      deleteWorkspace: (ws, displayTitle) => openDeleteWorkspace(shell, controller, ws, displayTitle),
      archiveWorkspace,
      resolveFolderReveal,
    });
  let workbenchDisposed = false;
  function openRootDirectory(mode: "recent" | "blank" | "create") {
    if (workbenchDisposed) return;
    const owner = composition.handles[mode === "blank" ? "conversation.hero.workspace.directoryFlow" : "sidebar.workspaces.directoryFlow"];
    return openWorkspacePicker(shell, controller, mode, bridge, slots, owner);
  }
  const switcher = workspaceSwitcher(doc, controller, slots, composition.handles["conversation.hero.workspace"],
    workspaceBrowser.labels, () => openRootDirectory("blank"));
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
    const current = shell.querySelector<HTMLDialogElement>("dialog.rsi-shortcuts[open]");
    if (current) {
      (current.querySelector<HTMLDialogElement>("dialog[open]") ?? current).requestClose();
      return;
    }
    const dialog = doc.createElement("dialog");
    dialog.className = "rsi-shortcuts";

    const header = doc.createElement("header");
    const title = doc.createElement("h2");
    title.id = "rsi-shortcuts-title";
    title.textContent = t("shortcuts.title");
    dialog.setAttribute("aria-labelledby", title.id);
    const close = doc.createElement("button");
    close.type = "button";
    close.className = "rsi-shortcuts-close";
    close.setAttribute("aria-label", t("shortcuts.close"));
    close.append(icon(doc, "close"));
    close.addEventListener("click", () => dialog.requestClose());
    header.append(title, close);

    const status = doc.createElement("p");
    status.className = "rsi-shortcut-status";
    status.setAttribute("role", "status");

    dialog.append(header, status);
    shell.append(dialog);
    dialog.addEventListener("close", () => dialog.remove(), {once:true});
    dialog.showModal();
    openShortcutEditor(module => {
      if (!dialog.open || !dialog.isConnected) return;
      status.textContent = "";
      module.mountKeyboardShortcuts(dialog, status, shortcuts, isCompositionKey);
    }, () => {
      status.textContent = t("nav.panelLoadFailed", {name:t("shortcuts.title")});
    }, () => { status.textContent = t("workspace.loading"); });
  };
  const shortcutButton = doc.createElement("button");
  shortcutButton.id = "rsi-edit-shortcuts";
  shortcutButton.type = "button";
  shortcutButton.className = "rsi-btn";
  let removeGeneralSettings: (() => void) | undefined;
  const removeGeneralSection = slots.forGeneration("rsi.settings", "rsi.settings").register({
    slot:"settings.section", id:"general", order:0, titleKey:"settings.tab.general", icon:"settings",
    render:lazySection(() => import("./general-settings.ts"), (mod, host) => {
      removeGeneralSettings ??= mod.registerGeneralSettings(slots, shortcutButton, toggleShortcuts, controller,
        bridge, () => browserFeatureEnabled, service.desktopUpdate, confirmations);
      return mod.renderGeneralSettings(host, slots);
    }),
  });
  let remoteSectionImpl: ReturnType<typeof import("./remote-settings.ts")["createRemoteSettingsSection"]> | undefined;
  function registerLazyRemoteSettings() {
    const unregister = slots.forGeneration("rsi.remote", "rsi.remote").register({
      slot: "settings.section",
      id: "remote-connection",
      order: 30,
      titleKey:"remote.title", icon:"remote",
      render:lazySection(() => import("./remote-settings.ts"), ({createRemoteSettingsSection}, host, ctx) => {
        remoteSectionImpl ??= createRemoteSettingsSection(composition.handles, controller.mux, bridge, shell);
        return remoteSectionImpl.render(host, ctx);
      }),
    });
    return () => {
      remoteSectionImpl?.dispose();
      remoteSectionImpl = undefined;
      unregister();
    };
  }
  let removeRemoteSettings = registerLazyRemoteSettings();
  function registerLazyPresetSettings() {
    const actions = {
      captureBlankSelection: preset.captureBlankSelection,
      startAuthoringDraft() {
        settingsDialog.close();
        const workspace = controller.store.getSnapshot().activeWorkspaceId;
        if (!workspace) return startDraftWith("", true);
        navigateToConversation();
        clearHistorySearch();
        void controller.startNewSession(workspace, {agentPreset:"ptc"});
        promptInput.focus();
      },
    };
    return slots.forGeneration("rsi.agent-presets", "rsi.agent-presets").register({
      slot:"settings.section", id:"agent-presets", order:20, titleKey:"preset.settings", icon:"presets",
      render:lazySection(() => import("./agent-preset-settings.ts"), (mod, host) =>
        mod.mountPresetSettingsSection(host, controller, actions)),
    });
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
    opener?.focus();
    if (opener && doc.activeElement === opener) return;
    const launcher = settingsSlot.element.querySelector<HTMLElement>(
      `[data-slot="settings.launcher"] :is(${firstControlSelector})`,
    );
    launcher?.focus();
    if (launcher && doc.activeElement === launcher) return;
    if (settingsSlot.more.isConnected) settingsSlot.more.focus();
    else focusMain();
  }
  const settingsDialog = createSettingsDialogController(
    doc, shell, controller, slots, composition.handles, settingsSlot.button, localLauncher, restoreSettingsOpenerFocus,
  );
  const quota = createQuotaNotice(bottom.element, composition.handles["shell.quota-notice"], () => {
    settingsOpener = "open-settings";
    settingsDialog.open("models");
  }, focusMain);
  controller.onTurnFailure = code => {
    if (code === "provider.quota") quota.show(controller.setup.store.getSnapshot().allowed);
  };

  const pluginMenu = entryMenu(() => openPanel("plugins"), prompt => startDraftWith(prompt, true));
  const removeConversationMenu = registerConversationMenu(slots, pluginMenu);
  const removePluginSettingsLink = registerPluginSettingsLink(slots, () => openPlugins({kind:"list"}));
  function openPlugins(target: PluginDestination, signal?: AbortSignal) {
    settingsDialog.close();
    openPanel("plugins");
    activePanel?.navigate?.(target, signal);
  }

  modelButton.addEventListener("click", () => {
    if (!modelButton.isConnected || modelButton.popoverTargetElement) return;
    settingsOpener = "configure-models";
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
    if (focus) {
      const target = leftAside.inert || leftAside.hidden ? promptInput : opener.checkVisibility() ? opener : panels.more;
      target.focus();
    }
  }
  function openPanel(kind: "plugins" | "schedules" | PluginPanel, task?: ScheduleLink) {
    actionCards.closePage();
    const opener = typeof kind === "string" ? panels[kind] : kind.opener;
    dock.closeCompactDrawers();
    clearHistorySearch();
    let pending: {target:PluginDestination; signal?:AbortSignal} | undefined;
    let disposed = false;
    let resolved: PanelContent | undefined;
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
      navigate(target: PluginDestination, signal?: AbortSignal) {
        if (resolved) resolved.navigate?.(target, signal);
        else pending = {target, signal};
      },
    };
    activePanel = proxy;
    const failed = () => {
      if (disposed || activePanel !== proxy) return;
      close();
      const name = t(kind === "plugins" ? "nav.plugins" : "tasks.schedules");
      controller.store.setState(s => ({...s, lastError:t("nav.panelLoadFailed", {name})}));
    };
    if (typeof kind !== "string") {
      resolved = mountPluginPanel(slots, panelArea, toggle, kind, close);
    } else if (kind === "plugins") {
      openPluginWorkspace(({ mountPluginWorkspace }) => {
        if (disposed || activePanel !== proxy) return;
        resolved = mountPluginWorkspace(panelArea, controller, toggle, close, slots, composition.handles);
        if (pending && !pending.signal?.aborted) resolved.navigate?.(pending.target, pending.signal);
        pending = undefined;
      }, failed);
    } else {
      openScheduleWorkspace(({ mountScheduleWorkspace }) => {
        if (disposed || activePanel !== proxy) return;
        resolved = mountScheduleWorkspace(panelArea, controller, slots, toggle, close, startDraftWith, id => {
          showConversation();
          void controller.selectSession(id);
          promptInput.focus();
        }, pick => openWorkspacePicker(panelArea, controller, pick, bridge, slots, composition.handles["workspace.picker.directoryFlow"],
          t("workspace.scheduleDirectory")),task);
      }, failed);
    }
  }
  function startDraftWith(prompt: string, authoring = false) {
    navigateToConversation();
    const state = controller.store.getSnapshot();
    if (state.activeSessionId) controller.selectWorkspace(state.activeWorkspaceId, "blank");
    const draft = controller.store.getSnapshot().draft;
    if (authoring) {
      draft.preset = {id:"ptc", name:t("preset.ptc.name"), source:"system"};
      preset.sync();
    }
    if (prompt) setDraft((draft.text ? draft.text + "\n\n" : "") + prompt);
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
    } else openRootDirectory("create");
  }
  function openSettings(section?: string, opener?: HTMLElement) {
    settingsOpener = opener ?? "open-settings";
    settingsDialog.open(section);
  }
  const workspaceAdd = workspaceHeaderActions(shell, controller, slots, startSessionIn, () => openRootDirectory("recent"));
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
    service.localize();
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
    options.append(icon(doc, "sliders"));
    const menu = doc.createElement("div");
    menu.className = "rsi-directory-options";
    // The sidebar hands wheel input between its shortcuts and directory only.
    menu.addEventListener("wheel", event => event.stopPropagation(), {passive:true});
    element.append(heading, searchBtn, options, workspaceAdd.group, menu);

    function updateHeading() {
      heading.textContent = t(workspaceBrowser.getViewOptions().groupBy === "flat" ? "nav.sessionList" : "nav.workspaceList");
    }
    function localize() {
      closeMenu();
      updateHeading();
      options.title = t("nav.viewOptions");
      options.setAttribute("aria-label", options.title);
      menu.setAttribute("aria-label", options.title);
    }
    const closeMenu = bindSidebarMenu(options, menu, () => sidebarScroll, () => {
      const state = workspaceBrowser.getViewOptions();
      const material = doc.createElement("div");
      material.className = "rsi-menu-material";
      material.setAttribute("aria-hidden", "true");
      const choices = doc.createElement("div");
      choices.className = "rsi-directory-options-scroll";

      function group<K extends keyof WorkspaceViewOptions>(
        key: K, label: string,
        rows: [value: WorkspaceViewOptions[K], action: string, caption: string, glyph: WorkbenchIcon][],
      ) {
        const section = doc.createElement("div");
        section.setAttribute("role", "group");
        section.setAttribute("aria-label", t(label));
        const heading = doc.createElement("div");
        heading.className = "rsi-directory-options-heading";
        heading.setAttribute("aria-hidden", "true");
        heading.textContent = t(label);
        section.append(heading);
        for (const [value, action, caption, glyph] of rows) {
          const selected = state[key] === value;
          const row = doc.createElement("button");
          row.type = "button";
          row.dataset.action = action;
          row.setAttribute("role", "menuitemradio");
          row.setAttribute("aria-checked", String(selected));
          row.autofocus = selected && key === "groupBy";
          const text = doc.createElement("span");
          text.className = "rsi-directory-option-label";
          text.textContent = t(caption);
          row.append(icon(doc, glyph), text);
          if (selected) row.append(icon(doc, "check"));
          row.onclick = () => {
            menu.hidePopover();
            if (selected && value !== "manual") return;
            workspaceBrowser.setViewOptions({ [key]: value });
            if (key === "groupBy") updateHeading();
          };
          section.append(row);
        }
        if (choices.childElementCount) choices.append(doc.createElement("hr"));
        choices.append(section);
      }
      group("groupBy", "nav.groupBy.label", [
        ["workspace", "group-workspace", "nav.groupBy.workspace", "folder"],
        ["workspace-tree", "group-workspace-tree", "nav.groupBy.workspaceTree", "workspace-tree"],
        ["flat", "group-flat", "nav.groupBy.flat", "flat-list"],
      ]);
      group("orderBy", "nav.orderBy.label", [
        ["manual", "order-manual", "nav.orderBy.manual", "chevrons-up-down"],
        ["updated", "order-updated", "nav.orderBy.updated", "clock"],
      ]);
      group("archivedFilter", "nav.filterBy.label", [
        ["default", "filter-hide-archived", "nav.filter.hideArchived", "archive-off"],
        ["show", "filter-show-archived", "nav.filter.showArchived", "queue"],
        ["only", "filter-only-archived", "nav.filter.onlyArchived", "archive-check"],
      ]);
      menu.append(material, choices);
    }, () => {
      if (menu.contains(doc.activeElement)) options.focus({preventScroll:true});
      menu.replaceChildren();
    });
    localize();
    return {element, heading, localize, closeMenu};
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
      directoryScroll = workspaceBrowser.getViewOptions().groupBy === "flat" ? 0 : list.scrollTop;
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
    }, workspaceBrowser);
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
  function finishNavigation() {
    clearTimeout(railSlideTimer);
    const fading = leftAside.dataset.animating === "fade";
    delete leftAside.dataset.animating;
    if (fading) renderLeftSidebar();
  }
  function showRail() {
    leftAside.dataset.animating = "rail";
    renderLeftSidebar();
    railSlideTimer = setTimeout(finishNavigation, 450);
  }
  leftAside.addEventListener("transitionend", event => {
    if (event.target === leftAside && event.propertyName === "width") finishNavigation();
  });
  function toggleNavigation() {
    const layout = dock.store.getSnapshot();
    clearTimeout(railSlideTimer);
    if (layout.sidebarMode !== "drawer" && !doc.defaultView?.matchMedia?.("(prefers-reduced-motion: reduce)")?.matches) {
      leftAside.dataset.animating = layout.leftOpen ? "fade" : "expand";
      railSlideTimer = layout.leftOpen && !desktopMenu
        ? setTimeout(showRail, 150)
        : setTimeout(finishNavigation, 600);
    } else delete leftAside.dataset.animating;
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
    const phase = leftAside.dataset.animating;
    if (phase && (drawer || (phase === "expand") !== dockState.leftOpen)) {
      clearTimeout(railSlideTimer);
      delete leftAside.dataset.animating;
    }
    sidebarToggle?.setAttribute("aria-expanded", String(dockState.leftOpen));
    if (leftAside.dataset.animating === "fade") {
      clearHistorySearch();
      toolbar?.closeMenu();
      sidebarScroll.inert = true;
      workspaceBrowser.suspend();
      workspaceAdd.show(false);
      if (desktopMenu) {
        leftAside.inert = true;
        placeHeaderSessionButton();
      }
      return;
    }
    const reopening = sidebarScroll.inert && dockState.leftOpen;
    if (sidebarScroll.inert) sidebarScroll.inert = false;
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
      leftAside.append(railToggle, newAction?.element ?? newBtn, panels.root, directoryHost, footer, panels.choices);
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
      leftAside.append(brandBar, newAction?.element ?? newBtn, sidebarScroll, footer, panels.choices);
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
      if (reopening && workspaceBrowser.root.isConnected) {
        workspaceBrowser.render();
        workspaceAdd.show(true);
      }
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
      const scrollTop = directory.isConnected ? directory.scrollTop : 0;
      renderSidebarFrame();
      service.place();
      if (scrollTop) directory.scrollTop = scrollTop;
    }
    if (focused && focused !== doc.activeElement) {
      (leftAside.contains(focused) ? focused : findSidebarControl(leftAside, focused))?.focus({preventScroll:true});
    }
  };

  function prepareReviewOpen(tab: RightDockTab, explicit: boolean): boolean {
    if (tab.kind !== "builtin" || tab.tab !== "review") return false;
    if (!explicit && controller.store.getSnapshot().reviewStatus !== "idle") return false;
    if (
      slots.contributionsFor("sidebar.right.pane.tab").some(item => item.key === inspectorKey(tab)) ||
      slots.contributionsFor("rightbar").length ||
      slots.contributionsFor("rightbar.session").length
    ) {
      return false;
    }
    loadReviewLinesModule();
    void controller.loadDiffReview();
    return true;
  }

  function activateInspectorTab(tab: RightDockTab, explicit: boolean) {
    if (tab.kind !== "builtin" || tab.tab !== "review" || rightbar?.covered || tabHosts.get(tab)?.custom) return;
    loadReviewLinesModule();
    if (explicit || controller.store.getSnapshot().reviewStatus === "idle") void controller.loadDiffReview();
  }

  const tools = doc.createElement("button");
  tools.type = "button";
  tools.className = "rsi-btn-ghost rsi-tools-trigger";
  tools.dataset.action = "conversation-actions";
  tools.append(icon(doc, "more"));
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
    } else focusInspectorOpener();
  }

  function focusInspectorOpener() {
    (inspectorOpener.isConnected ? inspectorOpener : tools).focus();
  }

  function closeDrawer() {
    if (!rightAside.hidden) toggleInspector();
    else toggleNavigation();
  }

  const unpinnedViews = new Set<string>();
  let views: ReturnType<typeof createConversationViews> | undefined;

  async function openLocalSessionWorkspace() {
    const { activeSessionId } = controller.store.getSnapshot();
    const path = controller.localSessionWorkspace;
    if (!activeSessionId || !path) return;
    await localLauncher.load();
    if (workbenchDisposed || controller.store.getSnapshot().activeSessionId !== activeSessionId ||
        controller.localSessionWorkspace !== path) return;
    const {apps, choice, busy} = localLauncher.state.getSnapshot();
    if (busy) return;
    const chosen = apps.find(app => app.id === choice) ?? apps[0];
    if (!chosen) return;
    void localLauncher.launch(path, chosen, false).then(notice => {
      if (notice) controller.store.setState(s => ({ ...s, lastError: t(notice, {app: chosen.label}) }));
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
    render: host => mountPresetLabel(host, observations!.preset, controller.setup.presetRoster),
  });
  function bindPermission() {
    const state = controller.store.getSnapshot();
    const canPrepare = state.activeWorkspaceId && state.connected && controller.hostOwner.getSnapshot();
    permissionPresets.bind(
      observations,
      observations || canPrepare ? state.draft : undefined,
      controller.setup.effectivePermission,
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
  let leaving: CommandClaim["revision"] = null;
  function updatePlanMode(localize = false) {
    const revision = observations?.plan.getSnapshot();
    const active = !!revision;
    if (leaving && leaving !== revision) leaving = null;
    const changed = active === planOutlet.hidden;
    if (changed) {
      refreshHint();
      if (!active && planOutlet.contains(doc.activeElement)) promptInput.focus();
      if (planSlot) planSlot.show(active);
      else planOutlet.hidden = !active;
    }
    if (!active) return;
    if (changed || localize) {
      planLabel.textContent = t("composer.planActive");
      planButtonLabel.data = t("composer.planChip");
      leavePlan.ariaLabel = t("composer.leavePlan");
      leavePlan.title = `${leavePlan.ariaLabel} (/plan off)`;
    }
    const owner = observations?.owner.getSnapshot();
    const readOnly = owner !== true;
    if (changed || readOnly !== leavePlan.hidden) {
      if (readOnly && doc.activeElement === leavePlan) promptInput.focus();
      leavePlan.hidden = readOnly;
      planLabel.hidden = !readOnly;
    }
    const disabled = String(!!leaving);
    if (leavePlan.ariaDisabled !== disabled) leavePlan.ariaDisabled = disabled;
    if (owner === null) observations?.requestOwner();
  }
  leavePlan.onclick = async () => {
    const revision = observations?.plan.getSnapshot();
    if (!revision || leaving === revision) return;
    leaving = revision;
    updatePlanMode();
    const accepted = await executeSlash({id:"rsi.plan-policy.command", name:"plan"}, revision, "off");
    if (!accepted && leaving === revision) {
      leaving = null;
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
      jobList = createBackgroundJobs(doc, controller.mux, observations, copyText, () => syncJobList(true));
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

  let extensions: HTMLDialogElement | undefined;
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
  identity.append(conversationHeading, lineageHost, headerActions, island, headerUtilities, tools, headerCorner);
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
          target.querySelector<HTMLElement>(firstControlSelector) ??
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

  function localizeHeader() {
    inspectorOpener.title = t("dock.expand");
    inspectorOpener.setAttribute("aria-label", t("nav.workspaceInspector"));
    tools.title = t("view.moreActions");
    tools.setAttribute("aria-label", tools.title);
  }

  function renderTopbar() {
    const state = controller.store.getSnapshot();
    syncObservations(state);
    if (state.activeSessionId) {
      renderConversationTitle();
      if (views) views.syncVisibility();
      else {
        topbar.replaceChildren(identity, dockToggles);
        mainArea.setAttribute("aria-labelledby", conversationHeading.id);
        transcript.setAttribute("role", "tabpanel");
        transcript.tabIndex = 0;
        views = createConversationViews({
          controller, slots, mainArea, transcript, unpinned:unpinnedViews,
          actions:composition.handles["conversation.session.header.views.actions"],
          covered: () => !!reading,
          onVisibilityChange: syncNativeReading,
        });
        topbar.insertBefore(views.element, dockToggles);
      }
    } else {
      if (identity.parentNode) topbar.replaceChildren();
      syncDocumentTitle();
      mainArea.removeAttribute("aria-labelledby");
      transcript.removeAttribute("role");
      transcript.removeAttribute("aria-labelledby");
      transcript.removeAttribute("aria-label");
      transcript.tabIndex = -1;
      syncNativeVisibility();
    }

    syncHeaderEdges(dock.store.getSnapshot());
  }

  function buildChoices() {
    const { activeSessionId } = controller.store.getSnapshot();
    if (!activeSessionId) return;

    for (const { button, label } of exportActions) {
      button.textContent = `${t("view.export")} (${label})`;
      dockToggles.appendChild(button);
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
      const dialog = openServiceExtensions(shell, controller.mux, activeSessionId, () => {
        if (extensions !== dialog) return;
        extensions = undefined;
        if (controller.store.getSnapshot().activeSessionId === activeSessionId) tools.focus();
      });
      extensions = dialog;
    };
    dockToggles.append(sep2, feedback, services);

    const localPath = controller.localSessionWorkspace;
    if (localPath) void localLauncher.load().then(() => {
      if (!sep2.isConnected || controller.localSessionWorkspace !== localPath) return;
      if (!localLauncher.state.getSnapshot().apps.length) return;
      const sep = doc.createElement("hr");
      sep.className = "rsi-menu-sep";
      const openInTrigger = doc.createElement("button");
      openInTrigger.type = "button";
      openInTrigger.className = "rsi-btn-ghost rsi-menu-submenu-trigger";
      openInTrigger.dataset.action = "session-open-in";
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
      sep2.before(sep, openInTrigger);
    });
  }

  const renderSubmission = () => {
    const state = controller.store.getSnapshot();
    promptInput.enterKeyHint = !expanded && controller.preferences.store.getSnapshot().web.submit_key === "enter" ? "send" : "enter";
    stopBtn.hidden = !state.activeSessionRunning;
    updateComposer(state, true);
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
      } else renderTranscript("fold");
      if (codingChanged) views?.refresh();
    }
    void syncWorkbenchLocale(controller);
    syncDesktop();
    renderSubmission();
  });
  const unsubDisplay = controller.preferences.displayStore.subscribe(() => {
    foldRevision += 1;
    renderTranscript("fold");
    sessionPanel.setFoldMode(controller.preferences.displayStore.getSnapshot().transcript_view);
    syncStatistics();
  });
  const renderArchive = bindArchiveComposer(composerCard, promptInput);
  const renderComposerLabels = () => {
    const state = controller.store.getSnapshot();
    renderArchive(state.activeSummary, state.canArchive);
    renderHint();
    setExpanded(expanded);
    promptInput.ariaLabel = t("composer.input");
    promptInput.dataset.lineHint = t("composer.lineHint");
    addButton.title = t("composer.actions");
    addButton.setAttribute("aria-label", addButton.title);
    syncStopPermission(stopBtn, controller.hostOwner.getSnapshot());
    renderSubmission();
  };

  const renderModelOptions = (open = modelMenu.matches(":popover-open")) => {
    if (!modelButton.parentNode) return;
    const state = controller.store.getSnapshot();
    const setupSnap = controller.setup.store.getSnapshot();
    const {configuredModels, catalogLoaded, allowed} = setupSnap;
    const empty = configuredModels.length === 0;
    const unavailable = state.sessionModelUnavailableReason;
    const setup = empty && catalogLoaded && allowed && unavailable === null;
    if (setup !== (modelButton.dataset.action === "configure-models")) {
      if (setup && open) modelMenu.hidePopover();
      modelButton.popoverTargetElement = setup ? null : modelMenu;
      modelButton.dataset.action = setup ? "configure-models" : "model-options";
    }
    const selection = state.sessionModelSelection;
    const selected = setup || unavailable !== null ? null : selection?.model ?? setupSnap.defaultModel;
    const activeRouteKey = selected ? modelRouteKey(selected) : "";
    const currentRoutableModel = selected ? configuredModels.find(route =>
      route.deployment === selected.deployment && route.model === selected.model) : undefined;
    const desc = selected ? controller.setup.cachedDescription(activeRouteKey) : undefined;
    const effortValue = selection ? selection.reasoning_effort : setupSnap.defaultReasoningEffort;
    const effort = selected && (effortValue ?? desc?.profile?.reasoning_efforts?.default);
    const caption = selected ? modelDisplayName(setupSnap.modelDisplayNames, selected)
      : t(setup ? "composer.model.configure" : "composer.model.choose");
    const detail = effort ? " · " + effort : "";
    const label = setup ? null : t("composer.model.label") + " · " + caption + detail;
    const title = (activeRouteKey || caption) + detail;
    showModelLabel(caption, selected);
    if (modelEffort.textContent !== detail) modelEffort.textContent = detail;
    if (modelButton.ariaLabel !== label) modelButton.ariaLabel = label;
    if (modelButton.title !== title) modelButton.title = title;
    if (currentRoutableModel && !desc) void controller.setup.describeModel(currentRoutableModel);
    if (!open || setup) return;
    modelActions ??= createModelMenu({
      menu: modelMenu,
      trigger: modelButton,
      teamCell: teamMode.element,
      labelSlot: labelSlot && { slots, handle: labelSlot },
      optionsSlot: composition.handles["conversation.input.model.options"],
      panesSlot: composition.handles["conversation.input.model.pane"],
      reportFailure: message => controller.store.setState(s => ({...s, lastError:message})),
      configure() {
        settingsOpener = "model-options";
        settingsDialog.open("models");
      },
      chooseModel: applyComposerModelChange,
    });
    modelActions.update({
      models: configuredModels,
      displayNames: setupSnap.modelDisplayNames,
      route: currentRoutableModel,
      routeLabel: caption,
      effortProfile: desc?.profile?.reasoning_efforts,
      effortValue,
      statusText: unavailable ?? (empty ? t(catalogLoaded ? "composer.model.empty" : "composer.model.noCatalog") : ""),
      canConfigure: empty && allowed,
    });
  };

  modelMenu.addEventListener("beforetoggle", event => {
    if (event.newState === "open") {
      renderModelOptions(true);
      modelActions?.open();
    } else {
      if (modelMenu.contains(doc.activeElement)) modelButton.focus();
      modelActions?.hide();
    }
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
          captionRoute = null;
          captionText = "";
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
    const {lastError, signInRequired, languageUnavailable} = controller.store.getSnapshot();
    const err = signInRequired ? t("status.signInRequired")
      : lastError || (languageUnavailable && t("settings.languageUnavailable"));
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
    dismissBtn.addEventListener("click", () => {
      if (lastError) controller.clearError();
      else controller.store.setState(s => ({...s, languageUnavailable:false}));
    });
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

  const messageAction = (glyph: WorkbenchIcon, label: string, invoke?: () => void) => {
    const button = iconButton(glyph, label, invoke);
    button.className = "rsi-message-action";
    button.dataset.messageAction = glyph;
    return button;
  };

  type TranscriptRow = MessageRow & {
    inherited?: boolean;
    outcome?: HTMLElement;
    showReasoning?: boolean;
    renderedLocale?: string;
  };
  const actionCards = createActionCards(panes, controller, copyText, {
    slots, openView: id => views?.open(id), openPanel:panels.open, closePanel: () => showConversation(true),
  }, () => openPanel("plugins"), text => startDraftWith(text, true));

  const expandedOnEviction = new WeakSet<ConversationEntry>();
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
    const host = row.el;
    if (details.parentNode !== host) host.insertBefore(details, row.bodyEl!);
    update();
  }

  function createMessageBody(row: TranscriptRow) {
    const body = doc.createElement("div");
    body.className = "rsi-entry-body";
    body.dataset.textInteractionSource = "true";
    row.bodyEl = body;
    row.needsMarkdown = false;
    row.el.append(body);
    return body;
  }

  let pathRuns: ReturnType<typeof createUserPathRuns> | undefined;
  function renderUser(row: TranscriptRow, factory: boolean) {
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
      const paths = !row.inherited && !entry.imported && entry.factSeq !== undefined &&
        row.renderedMode === "chat" && entry.text.includes("@") && controller.primaryView;
      if (paths && pathRuns?.signal !== paths.signal) pathRuns = createUserPathRuns(paths, markdownFiles);
      row.restoreMasks = userTextRenderer.message(entry, paint => {
        if (row.renderedMode === "trajectory") paint(body, entry.text);
        else renderUserContent(body, entry.text, paint);
      }, paths ? pathRuns?.run : undefined);
    }
    row.stopFit?.();
    row.stopFit = row.renderedMode === "chat" && !factory ? fitUserBubble(body,entry.text) : undefined;
    if (focused) focusCopy(row);
  }

  function openWorkspacePath(path: string, line?: number) {
    openPresentedFile({path:workspacePathHex(path), textPath:path, name:path.slice(path.lastIndexOf("/") + 1), line});
  }
  const markdownFiles = {
    get root() { return controller.store.getSnapshot().activeWorkspace?.path; },
    open:openWorkspacePath,
  };

  function renderAssistant(row: MessageRow) {
    const source = row.displayText ?? row.entry.text;
    const body = row.bodyEl!;
    row.needsMarkdown = false;
    const view = !(row as TranscriptRow).inherited && !row.entry.imported && controller.primaryView;
    const bound = view && (source.includes("![") || row.entry.streaming)
      ? (row.imageScope ??= rowImages(view)) : undefined;
    const links = bound ? {...markdownFiles,image:bound.image} : markdownFiles;
    if (row.entry.streaming) {
      row.stream = streamMarkdown(body, copyText, links);
      row.stream(source, row.entry.textCursor);
    } else {
      const files = row.closing && source.includes("`")
        ? {...links, mentions:fileMentions(row.closing.files, row.closing.edits, markdownFiles.root)}
        : links;
      const pending = renderSafeMarkdown(body, source, copyText, files, "settle");
      if (pending) void pending.then(rendered => {
        if (rendered && row.fences?.body === rendered) row.fences.mount();
      });
    }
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
      if (!streaming && needsSettledMarkdown(nextText)) {
        row.needsMarkdown = true;
      } else {
        const continuous = !streaming && previous.textCursor &&
          nextText.length > previousText.length && nextText.startsWith(previousText);
        row.stream?.(nextText, entry.textCursor ?? (continuous ? previous.textCursor : undefined));
        if (streaming) {
          if (previous.reasoning !== entry.reasoning) {
            // A closed streaming preview advances only on a complete line.
            const extending = showReasoning && row.reasoning && !row.reasoning.details.open &&
              entry.reasoningCursor && entry.reasoningCursor === previous.reasoningCursor;
            if (!extending || entry.reasoning!.includes("\n", previous.reasoning!.length)) {
              syncReasoning(row, showReasoning);
            }
          }
          return;
        }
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
    const article = row.el;
    if (viewMode === "chat") {
      row.el.className = "rsi-entry rsi-entry-" + entry.role;
      row.el.dataset.entryId = entry.id;
    }
    if (entry.turnId) {
      row.el.dataset.turnId = entry.turnId;
    } else {
      delete row.el.dataset.turnId;
    }

    if (streaming) {
      article.replaceChildren();
      createMessageBody(row);
      row.needsMarkdown = true;
      syncReasoning(row, showReasoning);
      return;
    }
    row.stream = undefined;
    const toolWasOpen = row.tool?.element.open ?? false;
    const toolSummaryFocused = !!row.tool && row.tool.element.firstElementChild === doc.activeElement;
    row.tool?.setMounted(false);
    if (!streamedBody && viewMode === "chat") article.replaceChildren();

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
      // The ledger's dedicated source inspector owns program reads.
      const view = row.inherited || (viewMode === "trajectory" && entry.toolName === "run_code")
        ? undefined : controller.primaryView;
      const inspectTool = viewMode === "chat" && !row.inherited && entry.factSeq !== undefined
        ? () => inspectEntry(entry, false)
        : undefined;
      row.tool = createToolDisclosure(doc, entry, {
        owner: composition.handles["tool.call.toolview"],
        annotation: row.inherited ? undefined : composition.handles["tool.call.annotation"],
        copy: copyText,
        files: row.inherited || !codingTools ? undefined : markdownFiles,
        imageView: composition.handles["tool.call.images"],
        baseline: entry.toolName === "todo_write" && !row.inherited
          ? () => previousTodos(entry, controller.store.getSnapshot()) : undefined,
        onOpenSubagent: openSubagent,
        getCwd: () => sessionCwd(controller.store.getSnapshot()),
        view, onInspect: inspectTool, sourceTitle:displayText,
      });
      row.tool.element.open = toolWasOpen || (viewMode === "chat" && expandedOnEviction.delete(entry));
      const task = !row.inherited && entry.toolName==="schedule_create" && createdTask(entry);
      if (task) {
        const session=controller.store.getSnapshot().activeSessionId;
        if (session) body.append(scheduleCard(doc,task,id=>openPanel("schedules",{id,session})));
      }
      body.append(row.tool.root);
      if (toolSummaryFocused) row.tool.element.querySelector("summary")?.focus({ preventScroll: true });
    } else if (entry.imported && entry.isError) {
      body.textContent = t(`history.${entry.imported}`);
    } else if (!streamedBody) {
      if (entry.role === "assistant" && viewMode === "chat") row.needsMarkdown = true;
      else if (entry.role === "assistant" && entry.streaming) renderAssistant(row);
      else renderSafeMarkdown(body, displayText ?? entry.text, copyText);
    }

    if (entry.notice) renderNotice(article, entry, row.inherited ? undefined : controller);
    if (entry.previewOnly) {
      const note = doc.createElement("small");
      note.textContent = t("history.truncated");
      article.append(note);
    }
    if (entry.role === "tool" && entry.historicalSurface) {
      article.appendChild(renderHistoricalSurfaceEntry(doc, entry.historicalSurface));
    }

    if (entry.role === "assistant" && !entry.streaming && (row.inherited || entry.imported || viewMode === "trajectory")
        && !(entry.imported && entry.isError)) {
      const actions = doc.createElement("div");
      actions.className = "rsi-entry-actions";
      actions.append(copyButton(doc, "message", () => entry.text, copyText));
      row.actions = actions;
      article.appendChild(actions);
    }
    if (row.actions && !entry.streaming) {
      if (codingTools && viewMode === "chat") {
        const inspect = messageAction("list",t("trajectory.jump"),() => inspectEntry(entry,!!row.inherited));
        inspect.dataset.action = "inspect-trajectory";
        if (entry.role === "user") row.actions.prepend(inspect);
        else row.actions.append(inspect);
      }
      if (entry.role === "assistant") clocks.append(row.actions, entry.timestampMs);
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

  function presentLedgerEntry(el:HTMLElement, entry:ConversationEntry, inherited:boolean) {
    const row:TranscriptRow = {el,entry,inherited};
    buildOrUpdateArticle(row,entry,"trajectory",false,true);
    row.tool?.setMounted(true);
    return {
      get tool() { return row.tool?.element; },
      show(open:boolean) {
        if (open) row.restoreMasks?.();
        else if (row.restoreMasks) userTextRenderer.conceal(el);
        if (!inherited && entry.files) durableRows.messages?.updateImages(row);
      },
      updateStream(previous?:ConversationEntry) {
        // Only an expanded record can grow. The virtual list handles its own resizes.
        if (previous && liveDetailEnd < 0 && !trajectoryQuery && !durableRows.isVirtualized()) {
          liveDetailEnd = listEnd(scrollBody);
        }
        row.stream?.(entry.text,entry.textCursor);
        if (!previous || previous.reasoning !== entry.reasoning) syncReasoning(row,true);
      },
      dispose() {
        if (row.restoreMasks) {
          userTextRenderer.conceal(el);
          if (controller.store.getSnapshot().viewMode === "trajectory" &&
              (!trajectoryQuery || trajectoryModule!.matchesTrajectory(entry,trajectoryQuery))) {
            userTextRenderer.forget(entry);
          }
        }
        releaseMessage(row);
        removeReasoning(row);
        row.tool = undefined;
      },
    };
  }

  type TranscriptItem = FoldedChatItem | LedgerEntry;
  const makeTranscriptRows = (history: "current" | "inherited") => {
    const ownHistory = history === "current";
    const root = doc.createElement("div");
    root.className = "rsi-transcript-rows";
    root.addEventListener("click", event => {
      if (!(event.target instanceof Element)) return;
      const article = event.target.closest('button[aria-expanded="true"]')?.closest<HTMLElement>("article[data-record-role]");
      if (article) {
        chatEnd = liveDetailEnd = -1;
        virtualList.observeExpansion(article);
      }
    }, { passive: true });
    const MAX_RETAINED_ROWS = 96;
    const reconciledEntries = new Map<string, TranscriptRow>();
    const clearRows = () => {
      userTextRenderer.conceal(root);
      messages?.clearTurns();
      for (const row of reconciledEntries.values()) {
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
    let modelRequests:WorkbenchModelState["modelRequests"] | undefined;
    let lastRunning = false;
    const changePreview = ownHistory ? createPanelDetails(doc,"changes") : undefined;
    const tails = new WeakMap<HTMLElement, {failure?:HTMLElement; plan?: HTMLElement; edits?: HTMLElement; tail: TurnTail; session: string | null; locale: LocaleCode; schedules?:HTMLElement; deliveries?: PresentedFilesView}>();

    function appendActions(actions:HTMLElement, tail:TurnTail) {
      const {answer,turnId} = tail;
      if (answer?.text) actions.append(copyButton(doc, "message", () => answer.text, copyText));
      const result = controller.turnResult(turnId);
      const end = result?.end;
      if (end) {
        const available = branchable(end);
        const branch = messageAction("fork", t("view.branch"),
          available ? () => void controller.forkThroughTurn(turnId) : undefined);
        branch.dataset.action = "fork-turn";
        actions.append(branch);
        if (!available) {
          const reason = t("view.interruptedBranch");
          branch.removeAttribute("title");
          branch.setAttribute("aria-disabled","true");
          branch.setAttribute("aria-description", reason);
          const tip = buttonTip(branch, "rsi-message-tip", 200);
          tip.textContent = reason;
          actions.append(tip);
        }
      }
      if (answer) {
        const editor = controller.primaryView?.feedbackFor(answer);
        if (editor) actions.append(...messageFeedbackActions(root, controller, editor));
        if (codingTools) {
          const inspect = messageAction("list", t("trajectory.jump"), () => inspectEntry(answer,false));
          inspect.dataset.action = "inspect-trajectory";
          actions.append(inspect);
        }
        clocks.append(actions, answer.timestampMs);
      }
      return syncTurnOutcome(actions, undefined, result, "footer");
    }

    function renderTurnTail(actions: HTMLElement, tail?: TurnTail) {
      const previous = tails.get(actions);
      if (!tail && !previous) return;
      const state = controller.store.getSnapshot();
      const session = state.activeSessionId;
      const old = previous?.tail;
      const sameAnswer = tail && previous && previous.session === session && previous.locale === activeLocale
        && old?.turnId === tail.turnId && old.answer === tail.answer;
      const sameTurn = sameAnswer && old.sessionNumber === tail.sessionNumber;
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
            file => { if (current()) openPresentedFile(file); },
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
        statistics.release(usage, transcript);
        usage.remove();
      }
      if (old?.compare) actions.querySelector(".rsi-turn-changes")!.remove();
      let failure = previous?.failure;
      if (!sameAnswer) failure?.remove();
      if (!tail) {
        tails.delete(actions);
        return;
      }
      if (ownHistory && tail.seq && !sameAnswer) {
        if (previous) actions.replaceChildren();
        failure = appendActions(actions,tail);
      }
      const comparison = tail.compare
        ? messageAction("file-diff", t("review.turnFiles", {turn:tail.sessionNumber}), () => openComparison(tail.turnId))
        : undefined;
      if (comparison) {
        comparison.classList.add("rsi-turn-changes");
        comparison.dataset.turnId = tail.turnId;
        comparison.append(doc.createElement("span"));
      }
      statistics.appendTurnControls(actions, tail, comparison);
      if (comparison) updateTurnComparison(comparison, state);
      tails.set(actions, {tail, session, locale:activeLocale, deliveries, plan, edits,schedules,failure});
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
      openImage: showImage,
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
            if (image && valid()) showImage(image.src, image.name);
          },
        });
        const outlet = owner.mountOutlet(gallery, {
          props,
          mountFallback:host => slots.mountFactory("conversation.images.content", host, props,
            {focusOnRemoval:() => focusCopy(row)}),
          onSelection:(_, focused) => { if (focused) focusCopy(row); },
        });
        const stop = controller.onAttachmentPreviewRelease(expired => {
          if (!images.some(image => expired.has(image.src))) return;
          const focused = gallery.contains(doc.activeElement);
          releaseGallery(row);
          durableRows.messages?.updateImages(row);
          if (focused) focusCopy(row);
        });
        row.gallery = () => {
          stop();
          outlet.dispose();
          gallery.remove();
        };
      },
      refreshTurns() {
        previousFoldRev = -1;
        if (displayedChat && !flowSource) renderTranscript("fold");
      },
      openFile: openWorkspacePath,
    }) : undefined;

    let lastAssembledEntries: EntryList | undefined;
    let lastAssembledCoding: boolean | undefined;
    let lastAssembledCards: boolean | undefined;

    const projectItems = (entries:EntryList): readonly FoldedChatItem[] => {
      const policy = currentFoldingPolicy();
      root.classList.toggle("rsi-compact-work",policy.viewMode === "compact");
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
        earlierTurns:ownHistory ? controller.primaryView?.earlierTurns : 0,
        usageVersion:detailed ? controller.usageVersion : undefined,
        turnUsage:detailed ? turn => controller.turnUsage(turn) : undefined,
        canOfferAction:ownHistory ? turn => controller.canOfferAction(turn) : undefined,
        turnControls:ownHistory,
      });
    };

    const renderTurnFoldEl = workDisclosures(doc, manualDisclosures, () => {
      foldRevision += 1;
      renderTranscript("fold");
    }, id => ownHistory ? controller.turnResult(id) : undefined, clocks.append, ownHistory ? controller : undefined, ownHistory ? entry => inspectEntry(entry,false) : undefined,
      ownHistory ? composition.handles["tool.call.annotation"] : undefined, ownHistory ? () => controller.primaryView : undefined);

    const virtualList = createVirtualList<TranscriptItem, "chat" | "trajectory">({
      doc,
      scrollPort: scrollBody,
      insetBottom: () => composerHeight,
      onEndPositioned: ownHistory ? top => { chatEnd = top; } : undefined,
      host: root,
      getKey: item => "kind" in item ? item.key : item.id,
      estimateHeight: (item, mode) => {
        if (mode === "trajectory" || !("kind" in item)) return 30;
        if (item.kind === "action-card") return 150;
        if (item.kind === "turn-trigger") return 48;
        if (item.kind === "turn-tail") return item.tail.files || item.tail.schedules ? 100 : 32;
        if (item.kind === "tool-fold") return 34;
        if (item.kind === "turn-fold" || item.kind === "step-fold") return item.reasoningLine && !item.expanded ? 56 : 36;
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
        el.querySelector<HTMLElement>(".rsi-record-toggle, button.rsi-turn-trigger-head, .rsi-turn-fold-toggle, .rsi-tool-result > summary") ?? el,
      onUnmountItem: (_key, el) => {
        if (el.dataset.recordRole) {
          trajectory?.unmount(el);
          return;
        }
        statistics.release(el, transcript);
        messages?.releaseTurn(el);
        if (el.dataset.actionCard) actionCards.unmount(el);
        if (el.classList.contains("rsi-tool-fold")) renderTurnFoldEl.release(el);
        if (el.dataset.entryId) {
          const row = reconciledEntries.get(el.dataset.entryId);
          if (row) {
            if (row.restoreMasks) {
              userTextRenderer.conceal(el);
              if (controller.store.getSnapshot().viewMode === "chat") userTextRenderer.forget(row.entry);
            }
            releaseMessage(row);
            if (ownHistory && row.entry.role === "user" && row.entry.factSeq === undefined) {
              reconciledEntries.delete(row.entry.id);
            }
          }
        }
        if (reconciledEntries.size <= MAX_RETAINED_ROWS) return;
        for (const [k, r] of reconciledEntries) {
          if (!r.el.parentNode) {
            if (r.tool?.element.open) expandedOnEviction.add(r.entry);
            reconciledEntries.delete(k);
            if (reconciledEntries.size <= MAX_RETAINED_ROWS) break;
          }
        }
      },
      renderItem: (source, existingEl, _mode, index) => {
        if (!("kind" in source)) return trajectory!.render(source,!ownHistory,index + 1,existingEl);
        if (source.kind !== "entry") {
          if (source.kind === "action-card") return actionCards.render(source.card, existingEl);
          if (source.kind === "turn-tail") {
            const row = existingEl ?? doc.createElement("div");
            if (!existingEl) {
              const actions = doc.createElement("div");
              actions.className = "rsi-entry-actions";
              row.append(actions);
            }
            row.dataset.turnTail = source.tail.turnId;
            const actions = row.lastElementChild as HTMLElement;
            const files = renderTurnTail(actions, source.tail);
            messages?.renderTurn(row, actions, source.tail, files);
            return row;
          }
          if (source.kind === "turn-trigger" || source.kind === "turn-fold" || source.kind === "step-fold" || source.kind === "tool-fold") {
            return renderTurnFoldEl(source, existingEl);
          }
        }
        const item = source;
        const entry = item.entry;
        const turnNumber = item?.turnNumber ?? 0;
        const showReasoning = item?.showReasoning ?? true;
        const displayText = entryDisplayText(item);
        const existing = reconciledEntries.get(entry.id);
        const row: TranscriptRow = existing ?? {el:doc.createElement("article"), entry, inherited:!ownHistory};
        const el = row.el;
        if (existing) {
          if (!existingEl) {
            reconciledEntries.delete(entry.id);
            reconciledEntries.set(entry.id, existing);
          }
          const rowLocaleChanged = existing.renderedLocale !== activeLocale;
          if (existing.entry !== entry || existing.displayText !== displayText || rowLocaleChanged) {
            buildOrUpdateArticle(existing,entry,"chat",rowLocaleChanged,showReasoning,displayText);
          } else if (entry.reasoning && existing.showReasoning !== showReasoning) {
            syncReasoning(existing,showReasoning);
          }
        } else {
          buildOrUpdateArticle(row,entry,"chat",false,showReasoning,displayText);
          reconciledEntries.set(entry.id,row);
        }
        if (item.outcome || row.outcome) {
          const result = item.outcome && entry.turnId && ownHistory ? controller.turnResult(entry.turnId) : undefined;
          row.outcome = syncTurnOutcome(el, row.outcome, result, item.outcome);
        }
        if (row.turnNumber !== turnNumber) {
          row.turnNumber = turnNumber;
          if (turnNumber) el.dataset.turnNumber = String(turnNumber);
          else delete el.dataset.turnNumber;
        }
        if (entry.role === "user" || entry.role === "assistant") {
          const latest = entry.role === "user" ? lastUser : lastAnswer;
          const hover = turnNumber > 0 && (!ownHistory || entry !== latest);
          if (hover && !el.dataset.actionsReveal) el.dataset.actionsReveal = "hover";
          else if (!hover && el.dataset.actionsReveal) delete el.dataset.actionsReveal;
        }
        if (entry.role === "assistant") {
          const isIntermediate = !item.tail && lastTurns[turnNumber - 1]?.finalAssistantEntry !== entry;
          if (isIntermediate) el.dataset.intermediateReply = "";
          else delete el.dataset.intermediateReply;
          const closing = ownHistory ? item?.closing : undefined;
          if (closing?.files !== row.closing?.files || closing?.edits !== row.closing?.edits) {
            row.closing = closing;
            if (entry.text.includes("`")) row.needsMarkdown = true;
          }
          if (item.tail) {
            el.dataset.turnTail = item.tail.turnId;
            if (!row.actions) {
              row.actions = doc.createElement("div");
              row.actions.className = "rsi-entry-actions";
              el.append(row.actions);
            }
            const files = renderTurnTail(row.actions, item.tail);
            messages?.renderTurn(el, row.actions, item.tail, files);
          } else if (el.dataset.turnTail) {
            delete el.dataset.turnTail;
            messages?.releaseTurn(el);
            if (row.actions) {
              renderTurnTail(row.actions);
              row.actions.remove();
              row.actions = undefined;
            }
          }
        }
        if (messages) messages.render(row);
        else if (row.needsMarkdown && row.bodyEl) renderAssistant(row);
        else if (entry.role === "user" && !row.userContent && row.bodyEl) renderUser(row, false);
        row.restoreMasks?.();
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
      updateLive(live: ConversationEntry[]) {
        if (!displayedChat) {
          if (previousTranscriptMode !== "trajectory" ||
              !trajectory?.updateLive(live,virtualList.getMountedElement,trajectoryQuery)) return false;
          liveSource = live;
          return true;
        }
        // An intent entering or leaving the live tail changes the folded history.
        if (liveSource?.length !== replies.length || live.length !== replies.length ||
            live.some((entry, i) => entry.intentSeq !== undefined || entry.id !== replies[i]!.key)) return false;
        liveSource = live;
        for (let i = 0; i < replies.length; i++) {
          const item = replies[i]!;
          const entry = live[i]!;
          if (entry === item.entry) continue;
          item.entry = entry;
          const row = reconciledEntries.get(entry.id);
          if (row?.el.parentNode) {
            buildOrUpdateArticle(row, entry, "chat", false, item.showReasoning);
            messages?.render(row);
          }
        }
        return true;
      },
      retryLabel(id:string) {
        return reconciledEntries.get(id)?.el.querySelector<HTMLElement>('[data-notice="retry"] .rsi-process-title') ?? undefined;
      },
      render(
        entries: EntryList,
        mode: "chat" | "trajectory",
        modeChanged: boolean,
        localeChanged: boolean,
        query?: RegExp,
        layoutOpts?: VirtualListUpdateOptions & { resetMeasurements?: boolean },
      ) {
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
          || activeQuery !== query || layoutOpts?.resetMeasurements;
        if (modeChanged || localeChanged || !previous) {
          if (mode === "trajectory") {
            root.setAttribute("role","table");
            root.setAttribute("aria-label",t(ownHistory ? "view.trajectory" : "trajectory.inherited"));
          } else if (modeChanged) {
            root.removeAttribute("role");
            root.removeAttribute("aria-label");
            root.removeAttribute("aria-rowcount");
          }
        }
        const priorLive = liveSource;
        const retained = !historyChanged && priorLive === live
          && (mode === "chat" || modelRequests === state.modelRequests);
        liveSource = live;
        if (mode === "trajectory") {
          if (!retained) {
            previousFoldRev = foldRevision;
            activeQuery = query;
            modelRequests = state.modelRequests;
            previous = entries;
            root.classList.remove("rsi-compact-work");
            historyItems = trajectory!.project(flatEntries(entries),!ownHistory,running,query,live);
            const count = String(historyItems.length);
            if (root.ariaRowCount !== count) root.ariaRowCount = count;
            if (replies.length) replies = [];
          }
          if (ownHistory) trajectory!.sync(!!inheritedHistory);
        } else if (historyChanged) {
          previousFoldRev = foldRevision;
          activeQuery = query;
          let projected = entries;
          if (pending) for (const entry of live!) if (entry.intentSeq !== undefined) projected = appendEntry(projected, entry);
          historyItems = projectItems(projected);
          previous = entries;
        }
        if (retained) {
          // Loading inherited history can move the unchanged local rows.
          if (layoutOpts?.anchor) virtualList.restoreMountedAnchor(layoutOpts.anchor);
          return historyItems.length + replies.length;
        }
        if (mode === "chat" && live && (live !== priorLive || modeChanged)) {
          const shown = pending ? live.filter(entry => entry.intentSeq === undefined) : live;
          replies = shown.map(entry => ({
            kind:"entry", key:entry.id, entry, turnNumber:0, showReasoning:true,
          }));
        }
        const items = replies.length ? historyItems.concat(replies) : historyItems;
        const focused = doc.activeElement;
        const action = focused?.getAttribute("data-message-action");
        const actionRow = action && focused?.closest("[data-entry-id],[data-turn-tail]");
        virtualList.update(items, mode, layoutOpts);
        // Turn actions are installed after the article body.
        if (actionRow && actionRow.isConnected && !focused?.isConnected) {
          actionRow.querySelector<HTMLElement>(`[data-message-action="${CSS.escape(action)}"]`)?.focus({preventScroll:true});
        }
        // A settlement appends the same ID, even when Chat is off screen.
        if (live && priorLive?.length && priorLive !== live) {
          const last = entries.at(-1)?.id;
          let remaining: Set<string> | undefined;
          for (let i = 0; i < priorLive.length; i++) {
            const {id} = priorLive[i]!;
            if (id === last || id === live[i]?.id) continue;
            const row = reconciledEntries.get(id);
            if (!row?.entry.streaming || row.el.parentNode) continue;
            if (live.length && !remaining) {
              remaining = new Set();
              for (const entry of live) remaining.add(entry.id);
            }
            if (!remaining?.has(id)) reconciledEntries.delete(id);
          }
        }
        return items.length;
      },
      releaseSession() {
        changePreview?.close();
        if (!previous) return;
        virtualList.update([], "chat");
        virtualList.clearMeasurements();
        clearRows();
        previous = liveSource = lastAssembledEntries = modelRequests = undefined;
        lastAssembledCoding = lastAssembledCards = undefined;
        historyItems = replies = [];
        lastTurns = [];
      },
      getTurns: () => lastTurns,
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

  let pendingReveal: {entry:LedgerEntry; inherited:boolean; focus:boolean} | undefined;
  let pendingTrajectoryAnchor: {
    anchorToEnd: boolean;
    inheritedAnchor: ReturnType<typeof durableRows.captureAnchor>;
    anchor: ReturnType<typeof durableRows.captureAnchor>;
  } | undefined;
  function cancelTrajectoryLoad() {
    if (!pendingTrajectoryAnchor) return;
    pendingTrajectoryAnchor = undefined;
    transcript.removeAttribute("aria-busy");
  }

  function inspectEntry(entry:ConversationEntry, inherited:boolean) {
    trajectory?.reveal(entry,inherited);
    controller.store.setState(s => ({...s,viewMode:"trajectory"}));
    revealRecord({entry,inherited},true);
  }

  function revealRecord({entry,inherited}:{entry:LedgerEntry; inherited:boolean}, focus:boolean) {
    if (!trajectoryModule) {
      pendingReveal = {entry, inherited, focus};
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
  const running = runningStatus(doc, durableRows.retryLabel);
  transcript.append(flowHost, durableRows.root, running.element, surfaceStrip);

  const admittingRows = inboxRows(running.element, "before", userTextRenderer, controller);
  const steeringRows = inboxRows(running.element, "after", userTextRenderer, controller);
  function syncInbox(state:WorkbenchModelState, localize = false) {
    const inbox = displayedChat && !flowSource ? state.inbox : undefined;
    admittingRows(inbox?.admitting, localize);
    steeringRows(inbox?.steering, localize);
  }
  function syncRunning() {
    if (!displayedChat || flowSource || transcript.hidden) return running.hide();
    running.sync(controller.store.getSnapshot(), controller.runningSince);
  }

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

  const syncHistoryControls = (state: WorkbenchModelState) => {
    const hideEarlier = state.earlierHistoryBefore === null;
    const transferFocus = hideEarlier && doc.activeElement === earlierHistory;
    earlierHistory.hidden = hideEarlier;
    earlierHistory.ariaDisabled = String(state.loadingEarlierHistory);
    const tracing = !!state.activeSessionId && state.viewMode === "trajectory";
    trajectory?.showAfter(tracing ? errorBanner : undefined);
    conversationBody.classList.toggle("rsi-tracing", tracing);
    if (!tracing && trajectory?.filter.value) {
      trajectory.filter.value = "";
      trajectoryQuery = undefined;
    }
    if (transferFocus) transcript.focus({preventScroll:true});
  };

  function flowSnapshot(state: WorkbenchModelState) {
    return {
      entries:flatEntries(state.entries), inheritedEntries:state.inheritedEntries, liveEntries:state.liveEntries,
      admittingInputs:state.inbox.admitting, pendingInputs:state.inbox.steering, cwd:sessionCwd(state),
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
          syncInbox(controller.store.getSnapshot());
          running.hide();
          userTextRenderer.conceal();
          clearCommandView();
          quotePreview.dismiss();
          durableRows.messages?.show();
          lastDurableTurns = [];
          turnOutline.update(lastDurableTurns, readingWidth.getColumnWidth(), false);
        } else if (!transcript.hidden && displayedChat && displayedChat === controller.store.getSnapshot().activeSessionId) {
          renderTranscript();
          syncRunning();
        }
      }
      if (restore) transcript.focus({preventScroll:true});
    },
  });

  let renderedThrough: number | undefined;
  let readFrame: number | undefined;
  const {attention} = controller;
  function scheduleReading() {
    if (readFrame !== undefined || renderedThrough === undefined || !displayedChat ||
        !attention.get(displayedChat)?.reading.unseen || doc.visibilityState !== "visible" || !doc.hasFocus()) return;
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
  const stopReading = attention.rows.subscribe(() => {
    scheduleReading();
    const {activeSessionId} = controller.store.getSnapshot();
    if (!activeSessionId) return;
    const count = attention.get(activeSessionId)?.running_subagents;
    if (count === runningSubagents) return;
    if (sessionPanel.hasNativeBody() && attention.rows.getSnapshot()) void refreshPanelDetails();
    else panelDetails = undefined;
    syncStagePanels();
  });
  doc.defaultView?.addEventListener("focus", scheduleReading);
  doc.addEventListener("visibilitychange", scheduleReading);
  doc.addEventListener("visibilitychange", syncRunning);
  doc.addEventListener("close", scheduleReading, true);

  const renderTranscript = (change: "rows" | "fold" | "turn" | "controls" | "view" = "rows", prepended = false) => {
    renderedThrough = undefined;
    liveDetailEnd = -1;
    const state = controller.store.getSnapshot();
    const sessionChanged = previousTranscriptSessionId !== state.activeSessionId;
    if (sessionChanged) {
      toBottom.hidden = true;
      pendingReveal = undefined;
      cancelTrajectoryLoad();
      trajectory?.dispose();
      trajectory = undefined;
      previousTranscriptSessionId = state.activeSessionId;
      nativeOffset = undefined;
      pendingSessionOpenAnchor = true;
      if (transcript.hidden) releasePreviousSession();
    }
    if (transcript.hidden) {
      if (change === "view") views?.selectNative();
      return;
    }
    const savedAnchor = state.viewMode === "trajectory" ? pendingTrajectoryAnchor : undefined;
    if (savedAnchor && !trajectoryModule) return;
    cancelTrajectoryLoad();
    const locale = localeStore.getSnapshot();
    const modeChanged = previousTranscriptMode !== state.viewMode;
    if (modeChanged) {
      clearCommandView();
      quotePreview.dismiss();
      if (statistics.popup.matches(":popover-open")) statistics.popup.hidePopover();
    }
    const localeChanged = previousTranscriptLocale !== locale;
    if (nativeOffset !== undefined && !flowSource) {
      scrollBody.scrollTop = nativeOffset;
      nativeOffset = undefined;
      updateScrollPosition();
    }
    const virtual = durableRows.isVirtualized();
    const followLayout = displayedChat !== null && !pendingSessionOpenAnchor && !modeChanged && !virtual;
    let anchorToEnd = false;
    if (savedAnchor) anchorToEnd = savedAnchor.anchorToEnd;
    else if (!flowSource && !prepended && !trajectoryQuery && change !== "turn") {
      if (pendingSessionOpenAnchor) anchorToEnd = true;
      else if (followLayout) anchorToEnd = toBottom.hidden === true;
      else if (virtual && (change === "fold" || modeChanged)) anchorToEnd = durableRows.isPinnedToEnd();
      else if (modeChanged && state.viewMode === "trajectory") {
        anchorToEnd = scrollBody.scrollHeight - scrollBody.scrollTop - scrollBody.clientHeight <= 96;
      } else anchorToEnd = nearListEnd(scrollBody, chatEnd);
    }
    const keepRow = !flowSource && !anchorToEnd && (prepended || modeChanged);
    const inheritedAnchor = savedAnchor
      ? savedAnchor.inheritedAnchor
      : ((keepRow ? inheritedHistory?.rows.captureAnchor() : null) ?? null);
    const anchor = savedAnchor ? savedAnchor.anchor : (keepRow && !inheritedAnchor ? durableRows.captureAnchor() : null);
    if (change === "view") {
      views?.selectNative();
      syncStagePanels();
    }
    let filterText = "";
    if (trajectory && localeChanged) {
      filterText = trajectory.filter.value;
      trajectory.dispose();
      trajectory = undefined;
    }
    if (state.viewMode === "trajectory") {
      if (!trajectoryModule) {
        const pending = pendingTrajectoryAnchor = { anchorToEnd, inheritedAnchor, anchor };
        transcript.setAttribute("aria-busy", "true");
        if (displayedChat !== null) {
          displayedChat = null;
          durableRows.messages?.show(isBlank(state) ? undefined : state.viewMode);
          chatFlow?.show(false);
          readingWidth.setActive(false);
          if (!turnOutline.nav.hidden) turnOutline.update(lastDurableTurns, 0, false);
          syncStatistics();
        }
        const current = () => !workbenchDisposed && pendingTrajectoryAnchor === pending;
        void import("../features/conversation/trajectory-view.ts").then(module => {
          trajectoryModule = module;
          if (current()) renderTranscript("controls");
        }, () => {
          if (!current()) return;
          pendingReveal = undefined;
          controller.store.setState(s => ({ ...s, viewMode:"chat",
            lastError:t("nav.panelLoadFailed", {name:t("view.trajectory")}) }));
          if (doc.activeElement?.id === "rsi-tab-trajectory") doc.getElementById("rsi-tab-chat")?.focus();
        });
        return;
      }
      trajectory ??= trajectoryModule.createTrajectoryView(
        transcript,filterTrajectory,controller,revealRecord,change => {
          foldRevision++;
          renderTranscript(change);
        }, presentLedgerEntry, userTextRenderer.prefix,
      );
      if (filterText) trajectory.filter.value = filterText;
    }
    const empty = isBlank(state);
    if (change === "controls" || change === "view" || localeChanged) syncHistoryControls(state);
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
      chatEnd = -1;
      toBottom.hidden = !chat || anchorToEnd;
      if (!chat) durableRows.messages?.show(empty ? undefined : state.viewMode);
      chatFlow?.show(chat !== null);
      readingWidth.setActive(chat !== null);
      if (chat === null && !turnOutline.nav.hidden) {
        turnOutline.update(lastDurableTurns, 0, false);
      }
    }
    syncInbox(state, localeChanged);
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
    if (changed || localeChanged || change === "fold") syncRunning();
    if (!changed || chat) durableRows.messages?.show(empty ? undefined : state.viewMode);
    if (chat && durable && state.completedThrough !== undefined) {
      renderedThrough = state.completedThrough;
      scheduleReading();
    }
    const matches = inherited + durable;
    if (matches > 0) pendingSessionOpenAnchor = false;
    if (!chat && trajectory) {
      const status = trajectoryQuery && !matches ? t("trajectory.noMatches") : "";
      if (trajectory.status.textContent !== status) trajectory.status.textContent = status;
    }
    if (matches && anchorToEnd && !followLayout && !durableRows.isVirtualized()) followLatest();
    if (pendingReveal) {
      const target = pendingReveal;
      pendingReveal = undefined;
      if (state.viewMode === "trajectory" && trajectoryModule) {
        revealRecord(target, target.focus);
      }
    }
    if (chat !== null) {
      const turns = durableRows.getTurns();
      if (lastDurableTurns !== turns || changed) {
        lastDurableTurns = turns;
        if (turnOutline.update(turns, readingWidth.getColumnWidth(), true)) scheduleActiveTurn();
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
    if (!transcript.hidden) return renderTranscript("controls");
    cancelTrajectoryLoad();
    running.hide();
    userTextRenderer.conceal();
    clearCommandView();
    quotePreview.dismiss();
    trajectory?.showAfter();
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
      const target = selected?.querySelector<HTMLElement>(firstControlSelector) ??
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
  function filterTrajectory(text:string) {
    trajectoryQuery = text ? new RegExp(text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "iu") : undefined;
    renderTranscript();
    scrollBody.scrollTop = 0;
  }

  function syncComposerTakeover(state: WorkbenchModelState, restore = false) {
    const covered = interactionTakesComposer(state);
    if (composerCard.hidden === covered) return;
    const editing = composerCard.contains(doc.activeElement);
    composerCard.hidden = covered;
    if (covered) {
      closeComposerOverlays();
      if (editing) focusInteraction(interactionZone);
    } else if (restore && nativeComposerActive()) promptInput.focus({preventScroll:true});
  }
  let realInteractions: ReturnType<typeof createInteractionCards> | undefined;
  let interactionKey: string | undefined;
  const interactions = {
    render(localeChanged = false): string | undefined {
      const snap = controller.store.getSnapshot();
      if (!realInteractions && !hasPendingInteraction(snap)) return undefined;
      realInteractions ??= createInteractionCards(
        interactionZone, controller, slots,
        pending => {
          const {entries} = controller.store.getSnapshot();
          for (let i = entries.length - 1; i >= 0; i--) {
            const plan = writtenPlan(entries.at(i)!);
            if (plan && pending.text === plan.title + "\n\n" + plan.body) {
              return openHistoryDocument({type:"plan",seq:plan.seq});
            }
          }
          requestPane(() => dock.openDocument(pending));
        },
        composition.handles["conversation.approval.detail"],
        composition.handles["conversation.plan-review.actions"],
      );
      return realInteractions.render(localeChanged, panelDetails?.subagents?.byParent ?? agentLocation?.tree, dock.store.getSnapshot().chatTabs);
    },
    dispose() {
      realInteractions?.dispose();
    },
  };
  interactionKey = interactions.render();
  syncComposerTakeover(controller.store.getSnapshot());

  let nativeRequest = false;
  function openNativeInspector(tab: BuiltinRightDockTab) {
    requestPane(() => dock.selectRightTab({kind:"builtin", tab}));
  }

  function requestPane(select:() => void, split = false) {
    nativeRequest = true;
    try {
      select();
      if (rightbar?.covered) renderRightDock();
      const {rightTab,secondaryTab} = dock.store.getSnapshot();
      const host = tabHosts.get(split && secondaryTab ? secondaryTab : rightTab);
      if (host?.custom) host.outlet?.show(false);
      return host?.controls;
    } finally { nativeRequest = false; }
  }

  const openHistoryDocument:OpenHistory = ({type, seq}) =>
    requestPane(() => dock.openDocument({type, seq, id:type + "-" + seq}));

  function openPresentedFile(file: WorkspaceFileSelection, split = false) {
    const id = "file-" + file.path;
    const tab = dock.store.getSnapshot().openTabs.find(item => item.kind === "document" && item.id === id);
    const retained = tab && tabHosts.get(tab);
    requestPane(() => dock.openDocument({type:"file", ...file, id},{split}), split);
    // New panes read the line on mount. A retained pane needs every explicit request.
    retained?.controls?.openFile?.(file.line);
  }

  interface PaneControls {
    tab: "guide" | "files" | "tasks" | "terminal" | "document" | "chat" | "plugin" | "browser" | "review";
    setVisible?: (shown: boolean) => void;
    readonly statusButton?: HTMLButtonElement;
    openFile?: (line?: number) => void;
    focusAddress?: () => void;
    loadAddress?: (address:BrowserAddressResult) => void;
    reload?: () => void;
    localize?: () => void;
    syncPreviewTheme?: (colorChanged: boolean) => void;
    syncFiles?: () => void;
    findSource?: (target: Element) => boolean;
    dispose: () => void; sync?: () => void; fit?: () => { cols: number; rows: number } | undefined; focusFiles?: (path?:string) => void;
  }
  const tabHosts = createTabHostPool(createInspectorHost);
  const primaryHost = () => tabHosts.get(dock.store.getSnapshot().rightTab);

  let dockTabs: ReturnType<typeof buildDockHeader> | undefined;
  function resetDockViews(languageChanged = false) {
    inspectorDrag.cancel();
    if (languageChanged) {
      for (const [tab, host] of tabHosts.entries()) {
        if (host.controls?.tab !== "browser") {
          tabHosts.release(tab);
          continue;
        }
        // Replacing an iframe loses unsaved page state. Pending panes read the new locale on mount.
        host.controls.localize?.();
        host.floating?.remove();
        host.floating = undefined;
      }
    } else tabHosts.clear();
    secondaryHeader?.dispose();
    secondaryHeader = undefined;
    splitSize.divider.remove();
    rightAside.style.gridTemplateColumns = "";
    dockTabs?.dispose();
    dockTabs = undefined;
  }

  function selectedTab(split = false) {
    return doc.getElementById(split ? "rsi-inspector-secondary-selected" : "rsi-inspector-selected");
  }

  function revealSelectedTab() {
    if (dock.store.getSnapshot().openTabs.length < 2) return;
    const selected = selectedTab();
    if (selected?.tabIndex === 0) selected.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  function inspectorClose() {
    const button = iconButton("sidebar", t("dock.collapse"), () => toggleInspector());
    button.dataset.action = "close-inspector";
    return button;
  }

  function selectInspectorTab(tab: RightDockTab, keyboard = true, options?: { replaceGuide?: boolean }) {
    // A choice from secondary Start is activated by the split transition below.
    const peer = options?.replaceGuide && dock.store.getSnapshot().secondaryTab;
    const reviewStarted = !(peer && isGuideTab(peer)) && prepareReviewOpen(tab, true);
    dock.selectRightTab(tab, options);
    const {rightTab,secondaryTab} = dock.store.getSnapshot();
    const inSplit = !!secondaryTab && rightDockTabEquals(secondaryTab,tab);
    if (keyboard) selectedTab(inSplit)?.focus();
    if (!reviewStarted && !inSplit) activateInspectorTab(rightTab, true);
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
    const key = controller.activeTerminalKey;
    if (key) dock.selectRightTab({kind:"terminal",id:key},{replaceGuide:true});
  }
  async function terminalShells(signal:AbortSignal) {
    const {activeSessionId, activeWorkspaceId} = controller.store.getSnapshot();
    if (!activeSessionId && !activeWorkspaceId) {
      return [{id:"workspace",label:t("workspace.choose"),onSelect:() => { void openRootDirectory("blank"); }}];
    }
    const shells = activeSessionId ? (await controller.loadTerminalTabs())?.shells
      : await controller.workspaceShells(activeWorkspaceId!, signal);
    return shells?.map((shell, index) => ({
      id:"shell-" + shell.id, label:shell.label,
      current:selectedShell ? shell.id === selectedShell
        : "is_default" in shell ? shell.is_default === true : index === 0,
      onSelect:() => newTerminal(shell.id),
    })) ?? [];
  }

  function openBrowser(options?: { replaceGuide?: boolean }) {
    const id = dock.openBrowserTab(options);
    const {rightTab,secondaryTab} = dock.store.getSnapshot();
    const tab = secondaryTab?.kind === "browser" && secondaryTab.id === id ? secondaryTab : rightTab;
    if (tab.kind === "browser" && tab.id === id) return tabHosts.get(tab)?.controls;
  }

  function addBrowserTab(options?: { replaceGuide?: boolean }) {
    openBrowser(options)?.focusAddress?.();
  }

  function focusDrawer() {
    const active = doc.activeElement;
    if (active === doc.body || active?.closest("[inert]")) recoverRightbarFocus();
  }

  function focusAfterTabRemoval() {
    if (doc.activeElement !== doc.body) return;
    if (dock.store.getSnapshot().rightOpen) selectedTab()?.focus();
    else focusInspectorOpener();
  }

  function moveInspectorTab(tab: RightDockTab, move: typeof dock.floatTab, rect?: DockFloatRect) {
    const origin = doc.activeElement;
    move(tab, rect);
    const active = doc.activeElement;
    if (active !== origin && active !== doc.body) return;
    const host = tabHosts.get(tab);
    if (host) focusInspectorHeader(host);
  }

  const buffers = controller.documents;
  function tabBuffer(tab:RightDockTab) {
    const workspace = controller.localSessionWorkspace;
    if (!workspace || tab.kind !== "document") return;
    const item = dock.store.getSnapshot().documents.find(item => item.id === tab.id);
    if (item?.type === "file" && item.textPath) return buffers.get(documentKey(workspace,item.textPath));
  }
  function guardTabs(tabs:readonly RightDockTab[], close:()=>void) {
    const entries = tabs.flatMap(tab => tabBuffer(tab) ?? []);
    if (!entries.length) return close();
    const owner = controller.store.getSnapshot().activeSessionId;
    void allowClose(doc,buffers,entries).then(ok => {
      if (ok && owner === controller.store.getSnapshot().activeSessionId && shell.isConnected) close();
    });
  }
  const stopGuard = controller.registerBeforeSessionDeleteGuard(session =>
    allowClose(doc,buffers,buffers.dirty.filter(buffer => buffer.target === session),false));
  let recovered:HTMLElement|undefined;
  function recoverEdits() {
    const files = buffers.dirty.filter(b => b.retired);
    if (!files.length) {
      recovered?.remove();
      recovered = undefined;
      return;
    }
    if (!recovered) {
      recovered = doc.createElement("aside");
      recovered.className = "rsi-archive-notice rsi-recovered-edits";
      recovered.setAttribute("aria-label",t("edit.retired"));
      shell.append(recovered);
    }
    const heading = doc.createElement("span");
    heading.setAttribute("role","status");
    heading.textContent = t("edit.retired");
    recovered.replaceChildren(heading);
    for (const file of files) {
      const row = doc.createElement("details");
      const name = doc.createElement("summary");
      name.textContent = file.path;
      const area = doc.createElement("textarea");
      area.readOnly = true;
      area.setAttribute("aria-label",file.path);
      row.ontoggle = () => { area.value = row.open ? file.text : ""; };
      const discard = doc.createElement("button");
      discard.type = "button";
      discard.className = "rsi-btn-ghost";
      discard.textContent = t("edit.discard");
      discard.onclick = () => buffers.release(file);
      row.append(name,area,copyButton(doc,"source",() => file.text,copyText),discard);
      recovered.append(row);
    }
  }
  const preventLoss = (event: BeforeUnloadEvent) => { event.preventDefault(); event.returnValue = true; };
  const syncDirty = () => {
    recoverEdits();
    const layout = dock.store.getSnapshot();
    dockTabs?.update(layout);
    secondaryHeader?.update(layout);
    if (buffers.dirty.length) window.addEventListener("beforeunload",preventLoss);
    else window.removeEventListener("beforeunload",preventLoss);
  };
  const stopDirty = buffers.subscribe(syncDirty);
  function closeInspectorTab(tab: RightDockTab) {
    if (tab.kind === "terminal") {
      void controller.closeTerminalTab(tab.id);
      return;
    }
    if (tab.kind === "chat") {
      sideChat.close(tab.id);
      return;
    }
    guardTabs([tab], () => dock.closeTab(tab));
  }

  function toggleWebBrowserFeature() {
    browserFeatureEnabled = !browserFeatureEnabled;
    writeWebSidebarBrowserEnabled(browserFeatureEnabled);
    dock.resetBrowserTabs(browserFeatureEnabled ? loadBrowserCheckpoints(browserOrigin) : []);
  }

  transcript.addEventListener("focusin", event => {
    sessionPanel.dismissOverlay();
    // A control in newly laid-out content takes precedence over the previous scroll range.
    if (displayedChat && event.target !== transcript) chatEnd = listEnd(scrollBody);
  });
  transcript.addEventListener("click", event => {
    if (!browserFeatureEnabled || !panelArea.hidden || event.defaultPrevented || event.button ||
        event.altKey || event.metaKey || event.ctrlKey || event.shiftKey ||
        !(event.target instanceof Element) || controller.store.getSnapshot().viewMode !== "chat") return;
    const link = event.target.closest<HTMLAnchorElement>(".rsi-entry-assistant a[href]");
    if (!link || link.hasAttribute("download") || (link.protocol !== "https:" && link.protocol !== "http:") ||
        controller.preferences.store.getSnapshot().link_opening === "new-tab") return;
    event.preventDefault();
    openBrowser()?.loadAddress?.(parseBrowserAddress(link.href, browserOrigin));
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

    function stripTarget(x: number, y: number) {
      const hit = doc.elementFromPoint(x, y);
      if (!hit || hit !== chip.parentElement) return hit?.closest<HTMLElement>("[data-dock-strip-tab]");

      // In a gap, move past the last tab whose midpoint the pointer crossed.
      const forward = x > chip.getBoundingClientRect().right;
      const step = forward ? "nextElementSibling" : "previousElementSibling";
      let target = chip;
      for (let tab = chip[step]; tab instanceof HTMLElement; tab = tab[step]) {
        const box = tab.getBoundingClientRect();
        const middle = box.left + box.width / 2;
        if (forward ? x < middle : x > middle) break;
        target = tab;
      }
      return target;
    }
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
      const hit = stripTarget(e.clientX,e.clientY);
      if (over !== hit) {
        over?.removeAttribute("data-drag-over");
        over = hit ?? undefined;
        if (over && over !== chip) {
          over.dataset.dragOver = chip.compareDocumentPosition(over) & Node.DOCUMENT_POSITION_FOLLOWING ? "after" : "before";
        }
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
      else if (zone === "right") moveInspectorTab(tab, dock.openInSplit);
      else if (zone === "center") selectInspectorTab(tab,false);
      else moveInspectorTab(tab, dock.floatTab, {
        x:e.clientX - 64, y:e.clientY - 20, width:Math.min(bounds.width,580), height:640,
      });
    },{signal});
  }

  function buildDockActions() {
    const splitBtn = iconButton("split", t("dock.split"), dock.toggleSplit);
    splitBtn.className = "rsi-dock-icon-btn";
    splitBtn.dataset.dockAction = "split";
    const floatBtn = iconButton("float", t("dock.float"), () => {
      const state = dock.store.getSnapshot();
      moveInspectorTab(state.secondaryTab ?? state.rightTab, dock.floatTab);
    });
    floatBtn.className = "rsi-dock-icon-btn";
    const fullscreenBtn = iconButton("fullscreen", t("dock.fullscreen"), dock.toggleFullscreen);
    fullscreenBtn.className = "rsi-dock-icon-btn";
    fullscreenBtn.dataset.dockAction = "fullscreen";
    const closeBtn = inspectorClose();
    closeBtn.className = "rsi-dock-icon-btn";
    const chrome = doc.createElement("div");
    chrome.className = "rsi-dock-chrome";
    chrome.append(floatBtn,fullscreenBtn,closeBtn);
    return {splitBtn,floatBtn,fullscreenBtn,closeBtn,chrome};
  }

  function buildDockHeader(dockState: DockLayoutState, shared?: ReturnType<typeof buildDockActions>) {
    const secondary = !!shared;
    const header = doc.createElement("div");
    header.className = "rsi-dock-header";
    if (secondary) header.classList.add("rsi-dock-secondary-header");
    const tabs = createInspectorTabs(doc, pluginTabs, slots, composition.handles, {
      secondary,
      select: (tab, keyboard) => selectInspectorTab(tab, keyboard),
      terminal:terminalTitle, renameTerminal:(key,title) => void controller.renameTerminalTab(key,title),
      close: closeInspectorTab,
      dirty:tab => !!tabBuffer(tab)?.dirty,
      closePeers(tab,scope) {
        const layout = dock.store.getSnapshot();
        const index = layout.openTabs.indexOf(tab);
        guardTabs(layout.openTabs.filter((item,i) => (scope === "right" ? i > index : i !== index) && item !== layout.secondaryTab && !layout.floating.some(f => f.tab === item)), () => {
          for (const key of dock.closePeerTabs(tab,scope)) void controller.closeTerminalTab(key);
        });
      },
      pinGuide: dock.pinGuide, splitWith:tab => moveInspectorTab(tab, dock.openInSplit), drag:dragDockTab,
    });
    const addTabBtn = iconButton("add", t("dock.addTab"), () => {
      const open = secondary ? dock.openInSplit : dock.selectRightTab;
      open({kind:"builtin",tab:"guide"});
      selectedTab(secondary)?.focus();
    });
    addTabBtn.className = "rsi-dock-add";
    addTabBtn.dataset.dockAction = "add-tab";
    const pin = iconButton("pin", t("dock.pinGuide"),dock.pinGuide);
    pin.className = "rsi-dock-icon-btn";
    pin.dataset.dockAction = "pin-guide";
    const fill = doc.createElement("div");
    fill.className = "rsi-dock-fill";
    const actions = shared ?? buildDockActions();
    const {splitBtn,floatBtn,fullscreenBtn,chrome} = actions;
    header.append(tabs.strip,pin,addTabBtn,fill);
    if (!secondary) header.append(splitBtn);
    header.append(chrome);

    function setToggle(button: HTMLButtonElement, pressed: boolean, key: string) {
      const value = String(pressed);
      if (button.getAttribute("aria-pressed") === value) return false;
      button.setAttribute("aria-pressed",value);
      button.title = t(key);
      button.setAttribute("aria-label",button.title);
      return true;
    }
    function syncControls(state: DockLayoutState) {
      const rightTab = secondary && state.secondaryTab || state.rightTab;
      tabs.update(state,secondary ? [rightTab] : primaryTabs(state),rightTab);
      addTabBtn.toggleAttribute("hidden",state.openTabs.some(isGuideTab));
      pin.toggleAttribute("hidden",!isGuideTab(rightTab));
      setToggle(pin,state.guidePinned,state.guidePinned ? "dock.unpinGuide" : "dock.pinGuide");
      if (!resize) return;
      if (setToggle(splitBtn,!!state.secondaryTab,state.secondaryTab ? "dock.unsplit" : "dock.split")) {
        floatBtn.dataset.dockAction = state.secondaryTab ? "float-secondary" : "float";
        if (state.secondaryTab) resize.observe(rightAside);
        else resize.unobserve(rightAside);
      }
      floatBtn.toggleAttribute("hidden",!isTabClosable(state,state.secondaryTab ?? rightTab));
      if (setToggle(fullscreenBtn,state.fullscreen,state.fullscreen ? "dock.exitFullscreen" : "dock.fullscreen")) {
        fullscreenBtn.replaceChildren(icon(doc,state.fullscreen ? "exit-fullscreen" : "fullscreen"));
      }
    }
    // Either divider can shrink the primary strip without a window resize.
    let width = 0;
    const resize = secondary ? null : new doc.defaultView!.ResizeObserver(entries => {
      for (const {target,contentRect} of entries) {
        const next = contentRect.width;
        if (target === rightAside) {
          if (next) splitSize.resize(next);
        } else {
          if (next && next < width) revealSelectedTab();
          width = next;
        }
      }
    });
    resize?.observe(tabs.strip);
    syncControls(dockState);
    return { header, actions, update:syncControls, dispose() { resize?.disconnect(); tabs.dispose(); header.remove(); } };
  }

  let secondaryHeader: ReturnType<typeof buildDockHeader> | undefined;
  if (buffers.dirty.length) syncDirty();
  const splitSize = createSplitDivider(rightAside,dock.setSplitRatio,inspectorDrag.bind);
  rightAside.addEventListener("keydown", event => {
    if (event.isComposing || event.defaultPrevented || event.altKey || !(event.ctrlKey || event.metaKey) ||
        event.code !== "KeyZ" || (event.target as Element).closest("textarea,input,[contenteditable]:not([contenteditable=false]),[data-terminal]")) return;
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

  const reviewView: ReviewView = {mode:"unified", page:1};

  type ReviewRenderer = typeof import("./review-lines.ts").renderReviewLines;
  let reviewRenderer: ReviewRenderer | "loading" | "failed" | undefined;
  let finishReviewBody: ((result: ReviewRenderer | "failed") => void) | undefined;
  let renderMountedReview: ((state: WorkbenchModelState) => void) | undefined;
  function cancelUnmountedReview() {
    if (!renderMountedReview && !workbenchDisposed) controller.cancelPendingReview();
  }

  function loadReviewLinesModule() {
    if (reviewRenderer) return;
    reviewRenderer = "loading";
    void import("./review-lines.ts").then(
      mod => complete(mod.renderReviewLines),
      () => complete("failed"),
    );
    function complete(result: ReviewRenderer | "failed") {
      reviewRenderer = result;
      finishReviewBody?.(result);
      finishReviewBody = undefined;
    }
  }

  let clearReviewHighlights: (() => void) | undefined;
  let reviewActions: (() => void) | undefined;
  function releaseReview() {
    finishReviewBody = undefined;
    reviewActions?.();
    reviewActions = undefined;
    clearReviewHighlights?.();
    clearReviewHighlights = undefined;
  }

  function reviewFileActions(content: HTMLElement, path: string, session: string) {
    const actions = doc.createElement("div");
    actions.className = "rsi-review-actions";
    const name = path.slice(path.lastIndexOf("/") + 1);
    const current = () => session === controller.store.getSnapshot().activeSessionId;
    const inSplit = () => !!content.closest(".rsi-dock-secondary");
    function preview() {
      if (!actions.isConnected || !current()) return;
      const split = inSplit();
      openPresentedFile({path:workspacePathHex(path), textPath:path, name}, split);
      if (doc.activeElement === doc.body) selectedTab(split)?.focus();
    }
    const open = iconButton("file", t("review.openFile") + " · " + path, preview);
    open.className = "rsi-diff-tool";
    open.dataset.reviewTool = "open-file";
    actions.append(open);
    const local = controller.localSessionWorkspace && localLauncher.button({
      workspace:() => current() ? controller.localSessionWorkspace : undefined,
      path, name:path,
      onStatus(message) {
        if (message) controller.store.setState(s => ({...s,lastError:message}));
      },
    });
    if (local) actions.append(local.element);

    const owner = composition.handles["deliverables.review.file.actions"];
    let unmount: (() => void) | undefined;
    if (owner) {
      const show = createFileActions(content, name, path, preview, () => selectedTab(inSplit())?.focus());
      const sync = () => show(slots.contributionsFor(owner.name).length ? owner : undefined);
      const stop = slots.subscribe(owner.name, sync);
      unmount = () => { stop(); show(); };
      sync();
    }
    reviewActions = () => { if (local) local.dispose(); unmount?.(); };
    return actions;
  }

  function renderReviewResult(content: HTMLElement, state: WorkbenchModelState, fileControls?: HTMLElement) {
    releaseReview();
    let controls: {bar: HTMLElement; actions?: HTMLElement} | undefined;
    if (fileControls) {
      const bar = doc.createElement("div");
      bar.className = "rsi-diff-tools";
      bar.append(fileControls);
      controls = {bar};
      if (state.reviewFile && state.activeSessionId) {
        controls.actions = reviewFileActions(content, state.reviewFile, state.activeSessionId);
        bar.append(controls.actions);
      }
      content.append(bar);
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
      const previous = state.reviewFiles.find(file => file.path === state.reviewFile)?.previous_path;
      empty.textContent = previous ? t("review.renamedFrom", {path:previous}) :
        t(!review ? "review.none" : review.changed_files === 0 ? "review.empty" : "review.noHunks");
      content.appendChild(empty);
    } else if (state.reviewHunks.length) {
      const {reviewHunks,reviewFile} = state;
      const draw = (render: ReviewRenderer) => {
        clearReviewHighlights = render(content, reviewHunks, reviewView, reviewFile ?? undefined, controls);
      };
      if (typeof reviewRenderer === "function") return draw(reviewRenderer);
      const notice = doc.createElement("p");
      notice.setAttribute("role", "status");
      content.append(notice);
      const finish = (result: ReviewRenderer | "failed") => {
        if (result === "failed") notice.textContent = t("nav.panelLoadFailed", {name:t("dock.review")});
        else {
          notice.remove();
          draw(result);
        }
      };
      if (reviewRenderer === "failed") return finish(reviewRenderer);
      notice.textContent = t("review.loading");
      finishReviewBody = finish;
      loadReviewLinesModule();
    }
  }

  function renderReviewPane(content: HTMLElement, closeBtn: HTMLElement, state: WorkbenchModelState) {
    const focusedReview = rightAside.contains(doc.activeElement)
      ? (doc.activeElement as HTMLElement).dataset.reviewControl : undefined;
    content.replaceChildren();
    closeBtn.dataset.reviewControl = "close";
    let fileControls: HTMLElement | undefined;
    if (state.reviewStatus === "ready" && state.reviewFiles.length > 0) {
      const controls = doc.createElement("div");
      controls.className = "rsi-review-files";
      const fileSelect = doc.createElement("select");
      fileSelect.className = "rsi-select";
      fileSelect.setAttribute("aria-label", t("review.changedFile"));
      fileSelect.dataset.reviewControl = "file";
      const {reviewFiles: page, reviewFile: selected} = state;
      const options: (ReviewChangedFile | {path:string})[] = selected && !page.some(file => file.path === selected)
        ? [...page, {path:selected}] : page;
      for (const file of options) {
        const {path} = file;
        const previous = "previous_path" in file && file.previous_path;
        const counts = "added" in file && (!previous || file.added || file.removed) ? ` (+${file.added} -${file.removed})` : "";
        const start = fileOptionStart(path, options);
        const opt = doc.createElement("option");
        opt.value = opt.title = path;
        const directory = start ? " · " + path.slice(0, start) : "";
        const origin = previous && counts ? " · " + t("review.renamedFrom", {path:previous}) : "";
        opt.textContent = path.slice(start) + counts + directory + origin;
        if (path === selected) opt.selected = true;
        fileSelect.append(opt);
      }
      fileSelect.title = fileSelect.value;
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
        more.setAttribute("aria-label", more.title = t(direction === "previous" ? "review.previousFiles" : "review.nextFiles"));
        more.textContent = direction === "previous" ? "‹" : "›";
        more.onclick = () => void controller.loadDiffReview({kind: "page", direction});
        if (direction === "previous") controls.prepend(more);
        else controls.append(more);
      }
      fileControls = controls;
    }

    renderReviewResult(content, state, fileControls);
    if (focusedReview) {
      const control = focusedReview === "close" ? closeBtn :
        content.querySelector<HTMLElement>(`[data-review-control="${CSS.escape(focusedReview)}"]`)
        ?? content.querySelector<HTMLElement>('[data-review-control="loading"]')
        ?? content.querySelector<HTMLElement>('[data-review-control="file"]')
        ?? content.querySelector<HTMLElement>("[data-review-control]") ?? closeBtn;
      control.focus({preventScroll:true});
    }
  }

  function layoutInspector(state: DockLayoutState) {
    rightAside.classList.toggle("is-floating-only",!state.rightOpen);
    rightAside.classList.toggle("is-fullscreen",state.rightOpen && state.fullscreen);
    inspectorSize.divider.hidden = rightAside.hidden || !state.rightOpen || state.fullscreen;
  }

  function mountFiles(host: InspectorHost, content: HTMLElement, close: HTMLButtonElement,
    sessionId: string, file?: WorkspaceFileSelection) {
    let focus: string | undefined;
    function mount({mountWorkspaceFiles}: typeof import("./workspace-files.ts")) {
      const files = mountWorkspaceFiles(content, close, controller, observationsFor(sessionId)!, fileTransfers,
        localLauncher, copyText, slots, composition.handles, file, selected => {
          const split = !!content.closest(".rsi-dock-secondary");
          if (selected) return openPresentedFile(selected, split);
          if (!file) return;
          const {path} = file;
          requestPane(() => dock.returnToFiles("file-" + path, split), split)?.focusFiles?.(path);
        });
      host.controls = {tab:"files", ...files};
      if (focus !== undefined && !host.element.hidden) files.focusFiles(focus);
    }
    if (filesModule) return mount(filesModule);

    const pending: PaneControls = {
      tab: "files",
      focusFiles(path) { focus = path ?? ""; },
      openFile(line) { if (file) file = {...file,line}; },
      dispose() {},
    };
    host.controls = pending;
    void import("./workspace-files.ts").then(module => {
      filesModule = module;
      if (host.controls === pending) mount(module);
    }, error => {
      if (host.controls === pending) content.textContent = error instanceof Error ? error.message : String(error);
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
    resetDockViews();
  }

  function recoverRightbarFocus() {
    const target =
      rightAside.querySelector<HTMLElement>('[data-action="close-inspector"]') ??
      rightAside.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]') ??
      mainArea.querySelector<HTMLElement>('textarea:not([disabled]), [contenteditable]:not([contenteditable=false]), button:not([disabled])') ??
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
    resetDockViews();
    const state = dock.store.getSnapshot();
    presentInspector(state);
    if (focusLostFromRightbar) {
      recoverRightbarFocus();
    }
    if (!rightbar?.covered) {
      activateInspectorTab(state.rightTab, false);
      if (state.secondaryTab) activateInspectorTab(state.secondaryTab, true);
    }
  }

  function renderRightDock(reason?: "locale") {
    const dockState = dock.store.getSnapshot();
    rightAside.hidden = !panelArea.hidden || (!dockState.rightOpen && !dockState.floating.length && !dockState.eagerTab);
    inspectorSize.divider.setAttribute("aria-label", t("dock.resize"));
    layoutInspector(dockState);
    renderDrawerScrim();
    if (reason === "locale" && dockTabs) {
      resetDockViews(true);
      presentInspector(dockState);
      return;
    }
    releaseRightDock();
    if (rightAside.hidden) {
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
    setVisible(shown:boolean):void;
    dispose():void;
  }

  function focusInspectorHeader(host:InspectorHost) {
    const label = host.content?.getAttribute("aria-labelledby");
    const control = label ? doc.getElementById(label) : host.floating?.querySelector<HTMLElement>('[data-dock-action="dock"]');
    control?.focus();
  }

  function createInspectorHost(tab:RightDockTab):InspectorHost {
    const element = doc.createElement("div");
    element.className = "rsi-dock-host";
    const tabId = rightDockTabDatasetValue(tab);
    element.dataset.dockHost = tabId;
    const host:InspectorHost = {
      element,
      setVisible(shown) { host.controls?.setVisible?.(shown); },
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
        dockTabs!.actions.closeBtn);
      pane.classList.add("rsi-dock-body");
      pane.setAttribute("role","tabpanel");
      if (before) before.replaceWith(pane);
      else element.append(pane);
      host.content = pane;
      if (before) {
        positionHost(tab,host,layout);
        host.setVisible(!element.hidden);
        if (!layer && !element.hidden) activateInspectorTab(tab,false);
      }
      if (restore) focusInspectorHeader(host);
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

  function buildFloatHeader(tab:RightDockTab, element:HTMLElement) {
    const header = doc.createElement("div");
    header.className = "rsi-dock-header";
    const grip = doc.createElement("span");
    grip.className = "rsi-dock-grip";
    const title = doc.createElement(tab.kind === "terminal" ? "button" : "span");
    title.className = "rsi-float-title";
    const back = iconButton("float",t("dock.dockTab"),()=> moveInspectorTab(tab, dock.dockTab));
    back.className = "rsi-dock-icon-btn";
    back.dataset.dockAction = "dock";
    const close = iconButton("close",t("dock.closeTab"),()=>closeInspectorTab(tab));
    close.className = "rsi-dock-icon-btn";
    header.append(grip,title,back,close);
    if (tab.kind === "terminal") {
      title.setAttribute("type","button");
      title.classList.add("rsi-btn-ghost");
      title.title = t("terminal.rename");
      title.onclick = grip.ondblclick = () => renameTerminalTitle(title, terminalTitle(tab.id).title,
        name => void controller.renameTerminalTab(tab.id,name));
    }
    bindFloatGrip(grip, element, inspectorDrag.bind,
      () => dock.store.getSnapshot().floating.find(item => item.tab === tab)!.rect,
      rect => dock.setFloatRect(tab, rect));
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
      const label = primary ? "rsi-inspector-selected" : "rsi-inspector-secondary-selected";
      if (content.id !== id) content.id = id;
      if (content.getAttribute("aria-labelledby") !== label) content.setAttribute("aria-labelledby",label);
    } else {
      content.removeAttribute("id");
      content.removeAttribute("aria-labelledby");
    }
    element.classList.toggle("rsi-dock-secondary",secondary);
    element.classList.toggle("is-floating",!!float);
    if (float) {
      if (!host.floating) {
        host.floating = buildFloatHeader(tab,element);
        element.prepend(host.floating);
      }
      const terminal = tab.kind === "terminal" ? terminalTitle(tab.id) : undefined;
      const title = terminal?.title ?? inspectorTabTitle(tab,layout,pluginTabs);
      const label = host.floating.querySelector(".rsi-float-title")!;
      const caption = terminal?.badge ? terminal.badge + " · " + title : title;
      if (label.textContent !== caption) {
        label.textContent = caption;
        if (terminal) label.setAttribute("aria-label",t("terminal.rename") + " · " + caption);
      }
      if (content.getAttribute("aria-label") !== title) content.setAttribute("aria-label",title);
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
    // Read outgoing scroll positions before header changes invalidate layout.
    const mounted = dockTabs;
    if (!dockTabs) {
      dockTabs = buildDockHeader(layout);
      rightAside.prepend(dockTabs.header);
    }
    tabHosts.sync(layout);
    mounted?.update(layout);
    dockTabs.header.hidden = !layout.rightOpen;
    if (layout.rightOpen && layout.secondaryTab) {
      if (!secondaryHeader) {
        secondaryHeader = buildDockHeader(layout,dockTabs.actions);
        splitSize.divider.setAttribute("aria-label",t("dock.resizeSplit"));
        splitSize.sync(layout.splitRatio);
        rightAside.append(splitSize.divider,secondaryHeader.header);
      } else secondaryHeader.update(layout);
    } else if (secondaryHeader) {
      dockTabs.header.append(dockTabs.actions.chrome);
      secondaryHeader.dispose();
      secondaryHeader = undefined;
      splitSize.divider.remove();
      rightAside.style.gridTemplateColumns = "";
    }
    for (const [tab,host] of tabHosts.entries()) positionHost(tab,host,layout);
  }


  function mountNativePane(entryHost: InspectorHost, dockState: DockLayoutState, state: WorkbenchModelState,
    closeBtn: HTMLButtonElement) {
    const content = doc.createElement("div");
    if (dockState.rightTab.kind === "browser") {
      const tab = dockState.rightTab;
      const restoreCheckpoint = dockState.browserTabs.find(item => item.id === tab.id)?.target;
      const workspace = state.activeWorkspaceId;
      content.classList.add("rsi-dock-body-browser");
      let focusFrom: Element | null = null;
      let address: BrowserAddressResult | undefined;
      const pending: PaneControls = {
        tab:"browser",
        focusAddress() { focusFrom = doc.activeElement; },
        loadAddress(result) { address = result; },
        dispose() {},
      };
      entryHost.controls = pending;
      void import("../features/sidebar-browser/sidebar-browser.ts").then(({mountSidebarBrowserPane}) => {
        if (entryHost.controls !== pending) return;
        const pane = mountSidebarBrowserPane({
          container:content, tabId:tab.id, restoreCheckpoint, applicationOrigin:browserOrigin,
          desktop:controller.desktopBridge, shortcuts, workspace,
          onOpenTab(target) {
            if (workspace && workspace === controller.store.getSnapshot().activeWorkspaceId) {
              openBrowser()?.loadAddress?.(target);
            }
          },
          onRelease() {
            tabHosts.release(tab);
            syncInspectorPanes(dock.store.getSnapshot());
          },
          onNavigate:target => dock.navigateBrowserTab(tab.id, target),
        });
        entryHost.controls = {tab:"browser", ...pane};
        if (address) pane.loadAddress(address);
        if (focusFrom && !entryHost.element.hidden &&
            (doc.activeElement === focusFrom || doc.activeElement === doc.body)) pane.focusAddress();
      }, () => {
        if (entryHost.controls !== pending) return;
        entryHost.controls = undefined;
        const notice = doc.createElement("p");
        notice.setAttribute("role","status");
        notice.textContent = t("nav.panelLoadFailed", {name:t("dock.browser")});
        content.append(notice);
      });
      return content;
    }

    if (dockState.rightTab.kind === "chat") {
      const {id} = dockState.rightTab;
      const mount = (chat: ReturnType<typeof createSideChat>) => {
        const pane = chat.mountPane(content, id);
        if (pane) entryHost.controls = {tab:"chat", ...pane};
      };
      if (realSideChat) mount(realSideChat);
      else void ensureSideChat().then(chat => {
        if (!chat || !content.isConnected || entryHost.content !== content) return;
        mount(chat);
        entryHost.setVisible(!entryHost.element.hidden);
      });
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
      entryHost.controls = {tab:"terminal", ...terminalPane.mountTerminalPane(content, controller, key)};
      return content;
    }
    const activeBuiltinTab = dockState.rightTab.kind === "builtin" ? dockState.rightTab.tab : "files";
    if (activeBuiltinTab === "guide") {
      entryHost.controls = {
        tab: "guide",
        ...mountInspectorStart({
          entryMenu: pluginMenu,
          host: content,
          focusOnRemoval: () => focusInspectorHeader(entryHost),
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
          connected: () => controller.store.getSnapshot().connected,
          openTerminal:newTerminal, shells:terminalShells,
          toggleWebBrowser: bridge.isDesktop ? undefined : toggleWebBrowserFeature,
        }),
      };
    } else if (activeBuiltinTab === "files") {
      const { activeSessionId: sessionId } = state;
      if (sessionId) {
        mountFiles(entryHost, content, closeBtn, sessionId, item);
      } else {
        content.textContent = t("files.session");
      }
    } else if (activeBuiltinTab === "review") {
      if (reviewRenderer === "failed") reviewRenderer = undefined;
      renderMountedReview = next => renderReviewPane(content, closeBtn, next);
      renderMountedReview(state);
      entryHost.controls = {tab:"review", dispose() {
        renderMountedReview = undefined;
        releaseReview();
        // Locale and presenter changes can remount this pane in the same call.
        queueMicrotask(cancelUnmountedReview);
      }};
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
      leftComposerActions.contains(doc.activeElement) || statistics.dock.contains(doc.activeElement));
    // Focus or popover callbacks can synchronously unload the active control.
    leftComposerActions.hidden = standardActions.hidden = active;
    statistics.dock.classList.toggle("is-activity-expanded", active);
    if (!active) return;
    closeComposerMenus();
    statistics.release(statistics.dock, promptInput);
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
      !state.activeSessionRunning && !hasUnsettled(state.inbox) &&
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

  function closeComposerOverlays() {
    closeComposerMenus();
    if (statistics.popup.matches(":popover-open")) statistics.popup.hidePopover();
    resetComposerDrop();
  }

  function syncReplacement(selected: HTMLElement | null, restore: boolean) {
    if (selected) closeComposerOverlays();
    if (!restore) return;
    const active = takeover ?? customBar;
    const target = active
      ? active.lastElementChild?.querySelector<HTMLElement>(
        'textarea:enabled, input:enabled:not([type=hidden]), button:enabled, a[href], [tabindex="0"], [contenteditable]:not([contenteditable=false])')
      : promptInput;
    target?.focus({preventScroll:true});
  }

  const nativeBar = doc.createDocumentFragment();
  nativeBar.append(composerCard, statistics.dock);
  shell.append(statistics.popup);
  const barOutlet = composition.handles["conversation.composer.bar"]?.mountOutlet(composerBar, {
    overlay:true, fallback:nativeBar,
    props(valid) {
      const state = controller.store.getSnapshot();
      const variant = isBlank(state) ? "hero" : "composer";
      return variant === "composer" || state.activeWorkspaceId ? {variant,occurrence:"main"} : {
        variant, occurrence:"main", disabled:true, placeholder:t("composer.chooseWorkspace"),
        onRequestWorkspace() {
          if (valid() && !takeover && customBar && panelArea.hidden) switcher.button.click();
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
      const kind = state.responseApproval || state.approvals.length ? "approval"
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
    firstEscape = undefined;
    syncStopPermission(stopBtn, controller.hostOwner.getSnapshot());
    if (controller.store.getSnapshot().approvals.length) interactions.render(true);
    preset.sync();
    updatePlanMode();
    suggestions.refreshCommands();
    if (suggestions.getCommandClaim()) updateComposer();
    if (modelButton.parentNode) teamMode.bind(observations);
    updatePermission();
  });
  let observedModel = controller.store.getSnapshot();
  let indexedHunks = observedModel.reviewHunks;
  inputQueue.render(observedModel, !!observedModel.activeSummary?.archived);
  let prevSetup = controller.setup.store.getSnapshot();
  if (!bridge.isDesktop) onboarding.syncModels(prevSetup);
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
  let firstEscape: {target:Element; at:number; released:boolean} | undefined;
  const unsubModel = controller.store.subscribe(() => {
    const prevModel = observedModel;
    const next = controller.store.getSnapshot();
    // Actions such as opening Review can publish a new state synchronously.
    observedModel = next;
    if (next.reviewHunks !== indexedHunks && next.reviewStatus !== "loading") {
      indexedHunks = next.reviewHunks;
      reviewView.page = 1;
      reviewView.pages = undefined;
    }
    const sessionChanged = next.activeSessionId !== prevModel.activeSessionId;
    if (firstEscape && (sessionChanged || next.lastTerminalTurn !== prevModel.lastTerminalTurn ||
        !next.activeSessionRunning || hasPendingInteraction(next) || next.viewMode !== prevModel.viewMode)) {
      firstEscape = undefined;
    }
    const previousInteraction = interactionKey;
    const interactionsChanged = next.approvals !== prevModel.approvals || next.questions !== prevModel.questions ||
      next.responseApproval !== prevModel.responseApproval;
    if (interactionsChanged) {
      const answering = !sessionChanged && composerCard.hidden && interactionZone.contains(doc.activeElement);
      interactionKey = interactions.render();
      syncComposerTakeover(next,answering);
    }
    if (sessionChanged) {
      fileTransfers.cancel();
      composerCard.querySelector(".rsi-feedback-toast")?.remove();
    }
    if (expanded && (sessionChanged || !next.draft.text)) setExpanded(false);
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
    const archiveChanged = !!next.activeSummary?.archived !== !!prevModel.activeSummary?.archived;
    if (sessionChanged || next.inbox !== prevModel.inbox || archiveChanged) inputQueue.render(next, !!next.activeSummary?.archived);
    if (next.inbox !== prevModel.inbox) syncInbox(next);
    if (archiveChanged || (next.activeSummary?.archived && (sessionChanged || next.canArchive !== prevModel.canArchive))) {
      renderArchive(next.activeSummary, next.canArchive);
      updateComposer(next);
    }
    if (!sessionChanged && (next.draft !== prevModel.draft || hasUnsettled(next.inbox) !== hasUnsettled(prevModel.inbox) ||
        next.activeSessionRunning !== prevModel.activeSessionRunning)) preset.sync();
    if (!sessionChanged && !next.activeSessionId && (next.draft !== prevModel.draft ||
        next.activeWorkspaceId !== prevModel.activeWorkspaceId)) updatePermission();
    if (sessionChanged) {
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
      trajectoryQuery = undefined;
      // The slot switch synchronously rebinds visible controls to the new Session.
      if (frameHero) showChoices(false);
      if (next.activeSessionId) views?.releaseSession();
      else {
        views?.dispose();
        views = undefined;
      }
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
      if (!next.connected) attachments.releasePreviews();
      syncPermissionLock();
      syncModelLock();
      if (!activityHost.hidden) {
        if (activityHost.contains(doc.activeElement)) promptInput.focus();
        activity?.update();
      }
    }
    const targetChanged = next.activeWorkspaceId !== prevModel.activeWorkspaceId || next.connected !== prevModel.connected;
    if (sessionChanged || targetChanged) refreshHint(next);
    if (!sessionChanged && targetChanged) {
      for (const [tab,host] of tabHosts.entries()) if (isGuideTab(tab)) host.controls?.sync?.();
    }
    if (frameHero && next.connected !== prevModel.connected) onboarding.showHome(next.connected);
    if (next.connected !== prevModel.connected || next.signInRequired !== prevModel.signInRequired) service.sync();
    if (
      next.workspaces !== prevModel.workspaces ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.sessions !== prevModel.sessions ||
      next.recentNext !== prevModel.recentNext || next.recentError !== prevModel.recentError || next.canArchive !== prevModel.canArchive ||
      sessionChanged
    ) {
      if (historySearch) historySearch.syncDirectory();
      else renderLeftSidebar(true);
    }
    if (sessionChanged) renderTopbar();
    else {
      if (next.historyLoaded !== prevModel.historyLoaded || next.connected !== prevModel.connected ||
          next.activeSummary?.draftKind !== prevModel.activeSummary?.draftKind) syncObservations(next);
      if (next.activeSessionId && (next.sessions !== prevModel.sessions || next.activeSummary !== prevModel.activeSummary)) renderConversationTitle();
      if (next.activeSessionId && (next.activeWorkspace?.path !== prevModel.activeWorkspace?.path ||
          next.activeWorkspaceId !== prevModel.activeWorkspaceId)) clearChoices();
    }
    if (next.activeSessionRunning !== prevModel.activeSessionRunning) renderSubmission();
    const historyOpened = next.historyLoaded && !prevModel.historyLoaded;
    const completed = next.lastTerminalTurn && (sessionChanged || next.lastTerminalTurn !== prevModel.lastTerminalTurn);
    if (completed && next.activeSessionId) void refreshActiveTelemetry(next.activeSessionId);
    if (!sessionChanged && (historyOpened || completed)) {
      if (sessionPanel.hasNativeBody()) {
        void refreshPanelDetails();
        if (!historyOpened) sessionPanel.refreshTools();
      } else if (completed) panelDetails = undefined;
    }
    if (sessionChanged || next.sessionModelSelection !== prevModel.sessionModelSelection ||
        next.sessionModelUnavailableReason !== prevModel.sessionModelUnavailableReason) {
      renderModelOptions();
    }
    if (next.lastError !== prevModel.lastError || next.signInRequired !== prevModel.signInRequired ||
        (next.languageUnavailable !== prevModel.languageUnavailable && !next.lastError && !next.signInRequired)) {
      renderErrorBanner();
    }
    const switchView = !sessionChanged && next.viewMode !== prevModel.viewMode;
    const stagePanelsChanged =
      sessionChanged || next.historyLoaded !== prevModel.historyLoaded ||
      next.activeWorkspace !== prevModel.activeWorkspace || next.workspaces !== prevModel.workspaces ||
      next.activeSessionRunning !== prevModel.activeSessionRunning ||
      interactionsChanged ||
      next.activeSummary?.cwd !== prevModel.activeSummary?.cwd ||
      next.mountedWorkspacePlugins !== prevModel.mountedWorkspacePlugins;
    if (stagePanelsChanged && !switchView) syncStagePanels();
    const historyControlsChanged = sessionChanged || switchView ||
      next.loadingEarlierHistory !== prevModel.loadingEarlierHistory || next.earlierHistoryBefore !== prevModel.earlierHistoryBefore;
    if (
      historyControlsChanged || next.historyLoaded !== prevModel.historyLoaded ||
      (!next.entries.length && hasUnsettled(next.inbox) !== hasUnsettled(prevModel.inbox)) ||
      next.activeSummary?.draftKind !== prevModel.activeSummary?.draftKind ||
      next.entries !== prevModel.entries || next.inheritedEntries !== prevModel.inheritedEntries ||
      (next.viewMode === "trajectory" && next.modelRequests !== prevModel.modelRequests) ||
      next.activeSessionRunning !== prevModel.activeSessionRunning || next.lastTerminalTurn !== prevModel.lastTerminalTurn ||
      next.workspaces !== prevModel.workspaces ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.activeWorkspace !== prevModel.activeWorkspace
    ) {
      const prepended = !sessionChanged && prevModel.loadingEarlierHistory &&
        (next.entries !== prevModel.entries || next.inheritedEntries !== prevModel.inheritedEntries) &&
        next.earlierHistoryBefore !== prevModel.earlierHistoryBefore;
      renderTranscript(switchView ? "view" : historyControlsChanged ? "controls" : "rows", prepended);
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
    } else if (next.liveEntries !== prevModel.liveEntries && !flowSource && !transcript.hidden) {
      if (next.completedThrough !== prevModel.completedThrough || !durableRows.updateLive(next.liveEntries)) {
        renderTranscript();
      }
    }
    if (stagePanelsChanged || next.modelRequests !== prevModel.modelRequests ||
        next.connected !== prevModel.connected || next.historyLoaded !== prevModel.historyLoaded) syncRunning();
    if (flowSource) {
      const previous = flowSource.get();
      if (previous.entries !== flatEntries(next.entries) || previous.inheritedEntries !== next.inheritedEntries ||
          previous.liveEntries !== next.liveEntries || previous.pendingInputs !== next.inbox.steering || previous.admittingInputs !== next.inbox.admitting ||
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
      syncSessionSurfaces();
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
        const blank = isBlank(next);
        const blankChanged = blank !== isBlank(prevModel);
        if (blankChanged && activeHeader === sessionHeader) scopedHeader?.update();
        if (customBar && (blankChanged || blank && !!next.activeWorkspaceId !== !!prevModel.activeWorkspaceId)) barOutlet?.update();
        if (chain && (blankChanged || next.activeSessionRunning !== prevModel.activeSessionRunning ||
            previousInteraction !== interactionKey)) stackOutlet?.update();
      }
    }
    if (historyOpened && renderMountedReview) void controller.loadDiffReview();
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
    if (sessionChanged || workspaceChanged) {
      renderRightDock();
    } else if (reviewChanged) {
      renderMountedReview?.(next);
    }
    if (next.terminalCatalog !== prevModel.terminalCatalog || next.terminalTabs !== prevModel.terminalTabs) {
      const prior = dock.store.getSnapshot();
      if (!sessionChanged && (next.terminalTabs.length !== prevModel.terminalTabs.length ||
          next.terminalCatalog !== prevModel.terminalCatalog)) {
        const opened = next.terminalTabs.find(tab => tab.key === controller.activeTerminalKey && tab.agentControlled &&
          !prevModel.terminalTabs.some(other => other.key === tab.key));
        dock.syncTerminalTabs(next.terminalTabs.map(tab => tab.key),opened?.key);
      }
      const layout = dock.store.getSnapshot();
      if (next.terminalTabs !== prevModel.terminalTabs && layout === prior) {
        dockTabs?.update(layout);
        secondaryHeader?.update(layout);
      }
      for (const [tab,host] of tabHosts.entries()) if (tab.kind === "terminal") {
        host.controls?.sync?.();
        if (host.floating) positionHost(tab,host,layout);
      }
    }
  });

  const unsubReview = controller.setup.autoReview.subscribe(updatePermission);
  const unsubSetup = controller.setup.store.subscribe(() => {
    const nextSetup = controller.setup.store.getSnapshot();
    if (!bridge.isDesktop) onboarding.syncModels(nextSetup);
    if (nextSetup.allowed !== prevSetup.allowed) {
      quota.refresh(nextSetup.allowed);
      syncPresetSettings();
      preset.sync();
      syncSessionSurfaces();
    }
    if (
      nextSetup.allowed !== prevSetup.allowed ||
      nextSetup.catalogLoaded !== prevSetup.catalogLoaded ||
      nextSetup.configuredModels !== prevSetup.configuredModels ||
      nextSetup.modelDisplayNames !== prevSetup.modelDisplayNames ||
      nextSetup.latestDescription !== prevSetup.latestDescription ||
      nextSetup.defaultModel !== prevSetup.defaultModel ||
      nextSetup.defaultReasoningEffort !== prevSetup.defaultReasoningEffort
    ) {
      renderModelOptions();
    }
    if (nextSetup.defaultPermission !== prevSetup.defaultPermission || nextSetup.autoFallback !== prevSetup.autoFallback) {
      updatePermission();
    }
    prevSetup = nextSetup;
  });

  const unsubDock = dock.store.subscribe(() => {
    const previous = prevDock;
    const next = prevDock = dock.store.getSnapshot();
    // New tabs are blank or restored. Navigation and closing can change saved addresses.
    if (browserFeatureEnabled && next.browserTabs !== previous.browserTabs &&
        next.browserTabs.length <= previous.browserTabs.length) {
      saveBrowserCheckpoints(previous.browserTabs, next.browserTabs);
    }
    const compactChanged = next.isCompactViewport !== previous.isCompactViewport;
    const sidebarChanged = next.leftOpen !== previous.leftOpen || next.sidebarMode !== previous.sidebarMode;
    const primaryChanged = next.rightOpen !== previous.rightOpen || next.rightTab !== previous.rightTab;
    const orderChanged = next.openTabs !== previous.openTabs;
    const enteringDrawer = next.rightOpen && next.isCompactViewport && (compactChanged || !previous.rightOpen);
    let restoreFocus;
    if (enteringDrawer && panelArea.hidden && !rightAside.contains(doc.activeElement)) {
      restoreFocus = focusDrawer;
    } else if (orderChanged && next.openTabs.length <= previous.openTabs.length && rightAside.contains(doc.activeElement)) {
      // Removal can replace the last tab with Start. Check focus after any terminal acknowledgement.
      restoreFocus = focusAfterTabRemoval;
    }
    const renamedBrowser = !orderChanged && next.browserTabs !== previous.browserTabs
      ? next.browserTabs.find((tab, i) => tab.target?.title !== previous.browserTabs[i]?.target?.title)
      : undefined;
    const tabsChanged = orderChanged || next.chatTabs !== previous.chatTabs || !!renamedBrowser;
    if (sidebarChanged || compactChanged || next.rightOpen !== previous.rightOpen) syncColumns();
    if (sidebarChanged) renderLeftSidebar();
    else if (compactChanged) renderDrawerScrim();
    if (primaryChanged || tabsChanged) clearChoices();
    if (compactChanged || next.rightOpen !== previous.rightOpen) syncHeaderEdges(next);
    if (slots.activeSessionId !== observedModel.activeSessionId) return;
    if (next.chatTabs !== previous.chatTabs) realSideChat?.syncTabs(previous.chatTabs);

    const hidden = !panelArea.hidden || (!next.rightOpen && !next.floating.length && !next.eagerTab);
    const remount = hidden !== rightAside.hidden || (!hidden && !dockTabs && !rightbar?.covered);
    if (remount) renderRightDock();
    if (remount || hidden || rightbar?.covered) {
      restoreFocus?.();
      return;
    }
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
      const secondary = splitChanged && next.secondaryTab;
      const reviewStarted = secondary && prepareReviewOpen(secondary, true);
      syncInspectorPanes(next);
      restoreFocus?.();
      if (primaryChanged || splitChanged ||
          (next.rightTab.kind === "browser" && next.rightTab.id === renamedBrowser?.id) ||
          (orderChanged && next.openTabs.indexOf(next.rightTab) !== previous.openTabs.indexOf(next.rightTab))) {
        revealSelectedTab();
      }
      if (secondary && !reviewStarted) activateInspectorTab(secondary, true);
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
    imageLightbox?.refreshLabels();
    removeRemoteSettings();
    removeRemoteSettings = registerLazyRemoteSettings();
    syncPresetSettings();
    preset.sync();
    panels.localize();
    toolbar?.localize();
    if (workspaceBrowser.root.isConnected) workspaceBrowser.render();
    renderLeftSidebar();
    clearChoices();
    localizeHeader();
    if (views) {
      renderConversationTitle();
      views.refresh();
    } else syncDocumentTitle();
    renderComposerLabels();
    updatePlanMode(true);
    goalBar.localize();
    updateTodos();
    inputQueue.localize();
    teamMode.render();
    renderModelOptions();
    renderErrorBanner();
    renderTranscript();
    syncSessionSurfaces();
    interactions.render(true);
    if (customBar && !observedModel.activeWorkspaceId && isBlank(observedModel)) barOutlet?.update();
    renderRightDock("locale");
    syncStagePanels();
    syncStatistics();
    settingsDialog.rerender();
  });

  const unsubTheme = bindSystemThemeListener(doc, controller.preferences.store, colorChanged => {
    for (const [,host] of tabHosts.entries()) host.controls?.syncPreviewTheme?.(colorChanged);
    if (colorChanged) syncSessionSurfaces();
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

  const unsubBridge = bridge.bindLifecycle(options?.desktopHello);

  const unsubKey = (() => {
    if (typeof window === "undefined") return () => {};
    const desktopAndWebWinMac = (desktopCombo: string, webCombo: string) => ({
      "desktop:macos": desktopCombo,
      "desktop:windows": desktopCombo,
      "desktop:linux": desktopCombo,
      "web:macos": webCombo,
      "web:windows": webCombo,
    });
    function focusedPanel(target:Element | null) {
      if (!target || target === doc.body) return;
      if (secondaryHeader?.header.contains(target)) return dock.store.getSnapshot().secondaryTab ?? undefined;
      for (const [tab,host] of tabHosts.entries()) {
        if (!host.element.hidden && host.element.contains(target)) return tab;
      }
    }
    if (bridge.isDesktop) {
      if (shortcuts.platform !== "macos") {
        function activePage() {
          if (!panelArea.hidden) return;
          const {rightOpen, rightTab, secondaryTab, floating} = dock.store.getSnapshot();
          if (secondaryTab || floating.length) {
            const tab = focusedPanel(doc.activeElement);
            if (tab?.kind === "browser" || tab?.kind === "document") return tab;
          }
          if (rightOpen) return rightTab;
        }
        const activeBrowser = () => {
          const tab = activePage();
          if (tab?.kind === "browser") return tabHosts.get(tab)?.controls;
        };
        shortcuts.register({
          id:"close-page", label:() => t("shortcuts.close-page"), combo:"Mod+KeyW", allowInInput:true,
          handler:() => {
            const tab = activePage();
            if (tab?.kind === "terminal") return closeInspectorTab(tab);
            if (tab?.kind !== "browser" && tab?.kind !== "document") {
              void bridge.invoke({kind:"close_window"});
              return;
            }
            closeInspectorTab(tab);
            focusAfterTabRemoval();
          },
        });
        for (const [id, combo, method] of [
          ["focus-browser-address", "Mod+KeyL", "focusAddress"],
          ["reload-browser-page", "Mod+KeyR", "reload"],
        ] as const) {
          shortcuts.register({
            id, combo, label:() => t("shortcuts." + id), allowInInput:true,
            available:() => Boolean(activeBrowser()?.[method]),
            handler:() => activeBrowser()?.[method]?.(),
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
    const compactPanel = () => {
      // Disabling the focused Submit button can leave the modal open with focus on body.
      const target = doc.activeElement;
      return focusedPanel(target === doc.body ? rightAside.querySelector("dialog:modal") : target);
    };
    const onResize = () => {
      const previous = dock.store.getSnapshot();
      if (leftAside.dataset.animating) finishNavigation();
      dock.syncViewportWidth(window.innerWidth, window.innerHeight, compactPanel);
      const current = dock.store.getSnapshot();
      if (current === previous) syncColumns();
      const focused = doc.activeElement;
      if (focused === doc.body && current.rightTab !== previous.rightTab) selectedTab()?.focus();
      else if (focused && (focused === trajectory?.filter || leftAside.contains(focused))) {
        focused.scrollIntoView({block:"nearest"});
      }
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
      if (target instanceof HTMLSelectElement && target.matches(":is(:open)")) return;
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
      if (target === promptInput && (ev.ctrlKey || ev.metaKey) && !ev.altKey) {
        const key = ev.key.toLowerCase();
        if (key === "z" || (key === "y" && ev.ctrlKey && !ev.shiftKey)) {
          ev.preventDefault();
          replayDraft(ev.shiftKey || key === "y");
          return;
        }
      }
      if (ev.key === "Escape" && !ev.ctrlKey && !ev.metaKey && !ev.altKey && !ev.shiftKey && target
          && (composerCard.contains(target) || transcript.contains(target))
          && !historySearch && drawerScrim.hidden && panelArea.hidden
          && (sessionPanel.getLayoutMode() !== "overlay" || sessionPanel.panel.hidden)) {
        const state = controller.store.getSnapshot();
        if (stopBtn.ariaDisabled !== "true" && state.activeSessionRunning && state.activeSessionId && !hasPendingInteraction(state)) {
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
      if (target && (ev.ctrlKey || ev.metaKey) && !ev.altKey && !ev.shiftKey && ev.key.toLowerCase() === "f") {
        for (const [,host] of tabHosts.entries()) {
          if (host.controls?.findSource?.(target)) {
            ev.preventDefault();
            return;
          }
        }
      }
      if (target === promptInput && ev.key === "Enter" && !ev.shiftKey && !ev.altKey && !ev.ctrlKey &&
          !ev.metaKey && !expanded && controller.preferences.store.getSnapshot().web.submit_key === "enter") {
        ev.preventDefault();
        submitPrompt(false);
        return;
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
    window.addEventListener("storage", dock.onStorage, options);
    window.addEventListener("resize", onResize, options);
    return () => listeners.abort();
  })();

  syncColumns();
  renderLeftSidebar();
  setDraft(controller.store.getSnapshot().draft.text);
  syncReadingVisibility();
  localizeHeader();
  renderTopbar();
  renderComposerLabels();
  renderModelOptions();
  syncUploadControls();
  showComposerSlots(slots.activeSessionId);
  renderErrorBanner();
  syncStagePanels();
  renderTranscript("controls");
  syncSessionSurfaces();
  renderRightDock();

  return {
    controller,
    slots,
    dock,
    bridge,
    openSettings,
    openPlugins,
    dispose() {
      stopDirty();
      recovered?.remove();
      stopGuard();
      window.removeEventListener("beforeunload",preventLoss);
      service.dispose();
      clearTimeout(railSlideTimer);
      doc.title = t("app.title");
      clearChoices();
      inspectorDrag.cancel();
      logoutConfirmation?.remove();
      stopReading();
      doc.defaultView?.removeEventListener("focus", scheduleReading);
      doc.removeEventListener("visibilitychange", scheduleReading);
      doc.removeEventListener("visibilitychange", syncRunning);
      running.hide();
      doc.removeEventListener("close", scheduleReading, true);
      scrollBody.removeEventListener("scroll", updateScrollPosition);
      seatSize.disconnect();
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
      toolbar?.closeMenu();
      workspaceBrowser.dispose();
      readingWidth.dispose();
      interactions.dispose();
      sessionPanel.dispose();
      turnOutline.dispose();
      clearCommandView();
      promptInput.dispose();
      quotePreview.dispose();
      modelActions?.dispose();
      permissionPresets.dispose();
      imageLightbox?.dispose();
      preset.dispose();
      suggestions.dispose();
      settingsDialog.dispose();
      settingsSlot.dispose();
      onboarding.dispose();
      removePluginSettingsLink();
      removeConversationMenu();
      removePresetSettings?.();
      sideChat.close();
      actionCards.reset();
      removeRemoteSettings();
      removeGeneralSection();
      removeGeneralSettings?.();
      unsubComposer();
      unsubDisplay();
      workbenchDisposed = true;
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
      fileTransfers.cancel();
      unsubInspectorSlots();
      sessionSurfaces?.dispose();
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
      unsubSetup();
      unsubReview();
      unsubModel();
      stopOwner();
      unsubMedia();
      composition.dispose();
      attachments.dispose();
      controller.dispose();
    },
  };
}
