import { createUsageControls } from "../features/conversation/usage-controls.ts";
import { renderPresentedFiles } from "../features/conversation/presented-files.ts";
import { tabList } from "../primitives/tab-list.ts";
import { createInteractionCards } from "./interaction-cards.ts";
import { singleRootSlot } from "./single-root-slot.ts";
import { agentPresetPicker } from "./agent-preset-picker.ts";
import { registerRemoteSettings } from "./remote-settings.ts";
import { registerPresetSettings } from "./agent-preset-settings.ts";
import { createReadingWidthController } from "../features/conversation/reading-width.ts";
import { createChildChat } from "../features/conversation/child-chat.ts";
import { createToolDisclosure } from "../features/conversation/tool-output.ts";
import type { SessionMetrics } from "../models/usage.ts";
import { createSessionPanel } from "../features/conversation/session-panel.ts";
import {
  assembleConversationTurns,
  projectFoldedChatItems,
  type AssembledTurn,
  type FoldedChatItem,
  type TurnTail,
  type FoldingPolicy,
} from "../features/conversation/process-folding.ts";
import { createTurnOutlineRail } from "../features/conversation/turn-outline.ts";
import { createImageLightbox } from "../features/conversation/image-lightbox.ts";
import { createRichComposer, type CommandClaim } from "../features/composer/rich-composer.ts";
import {
  createQuotePreviewController,
  serializePromptWithQuotes,
  splitLeadingBlockquotes,
} from "../features/composer/quote-preview.ts";
import { createSearchableModelPicker } from "../features/composer/model-selection.ts";
import { createPermissionPresets } from "../features/composer/permission-presets.ts";
import { createWorkspaceBrowser, displayWorkspaceName, findSidebarControl } from "./workspace-browser.ts";
import { sidebarPanels } from "./sidebar-panels.ts";
import { createActionCards } from "./action-cards.ts";
import { slotList } from "./slot-list.ts";
import { openWorkspacePicker } from "./workspace-picker.ts";
import { createTeamMode } from "../features/composer/team-mode.ts";
import { createGoalBar } from "./goal-bar.ts";
import { mountScheduleWorkspace } from "./schedule-workspace.ts";
import { mountTasks } from "./tasks.ts";
import { observeSession, type SessionObservations, type SessionPanelDetails } from "../models/session-observations.ts";
import { renderReviewLines } from "./review-lines.ts";
import { mountWorkspaceFiles, type WorkspaceFileSelection } from "./workspace-files.ts";
import { createFileTransferManager } from "../features/files/file-drag.ts";
import {
  isSidebarBrowserEnabled,
  SIDEBAR_BROWSER_SHORTCUT_DEFAULTS,
  writeWebSidebarBrowserEnabled,
} from "../features/sidebar-browser/url.ts";
import {
  loadBrowserCheckpoints,
  saveBrowserCheckpoints,
  type BrowserTabCheckpoint,
} from "../features/sidebar-browser/navigation.ts";
import {
  mountSidebarBrowserPane,
  type SidebarBrowserPaneHandle,
} from "../features/sidebar-browser/sidebar-browser.ts";
import { mountPluginWorkspace, registerPluginSettingsLink } from "./plugin-workspace.ts";
import { createHistorySearch } from "./history-search.ts";
import { openRenameSession } from "./rename-session.ts";
import { createArchiveAction } from "./archive-session.ts";
import { conversationTitle } from "../models/navigation.ts";
import type { TranscriptViewMode } from "../models/client-preferences.ts";
import { createUserMessagePrefixReader, createUserMessageRenderer } from "../features/secret-mask/user-message.ts";
import { createLocalLauncher, mountOpenInAppButton } from "../features/open-in-app/open-in-app.ts";
import { mountTerminalPane } from "../features/terminal/terminal-pane.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { bindInputModality } from "../primitives/input-modality.ts";
import { createInspectorDivider } from "../primitives/inspector-divider.ts";
import { createVirtualList, type VirtualListAnchor } from "../primitives/virtual-list.ts";
import { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import {
  BUILTIN_RIGHT_DOCK_TABS,
  createDockStore,
  pluginDockKey,
  rightDockTabDatasetValue,
  rightDockTabEquals,
  truncateDockTabTitle,
  type RightDockTab,
} from "../kernel/dockkit.ts";
import { deviceLocale, localeStore, setLocale, t, type LocaleCode } from "../kernel/i18n.ts";
import { ShortcutRegistry } from "../kernel/shortcuts.ts";
import type { SandboxFramePool } from "../kernel/plugin-sandbox-host.ts";
import { SlotRegistry, type RegisteredSlotContribution } from "../kernel/slots.ts";
import { bindSystemThemeListener } from "../kernel/theme.ts";
import {
  WorkbenchController,
  type BrowserExportWritable,
  type ConversationEntry,
  type WorkbenchModelState,
  type WorkspaceItem,
} from "../models/session-store.ts";
import { modelRouteKey, type ModelRefWire } from "../models/setup-store.ts";
import { submitDelivery } from "../models/client-preferences.ts";
import type { PublishedFileRef } from "../kernel/streaming-upload.ts";
import { toggleKeyboardShortcuts } from "./keyboard-shortcuts.ts";
import { renderedMarkdownPrefix, renderSafeMarkdown, streamMarkdown } from "./markdown.ts";
import { openMessageFeedback } from "./message-feedback.ts";
import { transcriptClocks } from "./message-clock.ts";
import {
  createSessionSurfacesCoordinator,
  renderHistoricalSurfaceEntry,
} from "./session-surfaces-view.ts";
import { createSettingsDialogController } from "./settings-view.ts";
import { registerWorkflowRun } from "./workflow-run.ts";
import { registerGeneralSettings } from "./general-settings.ts";
import { installWorkbenchComposition } from "./core-factories.ts";

export interface MountedWorkbench {
  controller: WorkbenchController;
  slots: SlotRegistry;
  dock: ReturnType<typeof createDockStore>;
  bridge: DesktopBridgeClient;
  dispose(): void;
}

function matchesTrajectory(entry: ConversationEntry, query: RegExp): boolean {
  if (query.test(entry.text) || (entry.reasoning && query.test(entry.reasoning))
    || (entry.toolName && query.test(entry.toolName))) return true;
  const content = entry.toolResult?.content;
  return Array.isArray(content) && content.some(block => block?.type === "text"
    && typeof block.text === "string" && query.test(block.text));
}

function fillWorkspaceOptions(select: HTMLSelectElement, workspaces: WorkspaceItem[], selected: string | null) {
  select.replaceChildren();
  for (const workspace of workspaces) {
    const option = select.ownerDocument.createElement("option");
    option.value = workspace.id;
    option.textContent = displayWorkspaceName(workspace);
    option.title = workspace.location.kind === "ssh" ? `${workspace.location.target}:${workspace.path}` : workspace.path;
    option.selected = workspace.id === selected;
    select.append(option);
  }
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
  const bridge = options?.bridge ?? new DesktopBridgeClient();
  controller.attachDesktopBridge(bridge);
  slots.setActiveSession(controller.store.getSnapshot().activeSessionId);
  const browserOrigin = typeof location !== "undefined" ? location.origin : undefined;
  const restoredCheckpoints = loadBrowserCheckpoints(browserOrigin);
  const browserCheckpoints = new Map<string, BrowserTabCheckpoint>(
    restoredCheckpoints.map(cp => [cp.id, cp]),
  );
  let browserFeatureEnabled = isSidebarBrowserEnabled(bridge.isDesktop);
  const persistBrowserCheckpoints = () => {
    saveBrowserCheckpoints(Array.from(browserCheckpoints.values()));
  };
  const mountedBrowsers = new Map<string, { host: HTMLElement; handle: SidebarBrowserPaneHandle }>();
  const fileTransfers = createFileTransferManager();

  const dock = createDockStore(
    typeof window !== "undefined" ? window.innerWidth : 1440,
    browserFeatureEnabled ? restoredCheckpoints.map(cp => ({ id: cp.id, title: cp.title })) : [],
  );
  const shortcuts = new ShortcutRegistry({ runtime: bridge.isDesktop ? "desktop" : "web" });

  let settingsOpener: "configure-models" | "model-options" | "open-settings" = "open-settings";
  let modelScope: "session" | "turn" | "default" = "session";

  const shell = doc.createElement("div");
  shell.className = "rsi-workbench";

  const drawerScrim = doc.createElement("div");
  drawerScrim.className = "rsi-drawer-scrim";
  drawerScrim.hidden = true;
  drawerScrim.addEventListener("click", () => {
    dock.closeCompactDrawers();
  });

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

  const inspectorSize = createInspectorDivider(shell, rightAside);
  const syncInspectorWidth = () => {
    const state = dock.store.getSnapshot();
    if (state.rightOpen && !state.isCompactViewport) inspectorSize.sync(window.innerWidth, state.leftOpen);
  };
  const overlayOutlet = doc.createElement("div");
  const showOverlay = slotList(overlayOutlet, slots, "shell.overlay",
    (item, host) => slots.mountContribution(item, host, `overlay:${item.pluginId}:${item.id}`, undefined, "root"));
  const bottom = singleRootSlot(slots, "shell.bottom", doc.createElement("div"));
  const panes = doc.createElement("div");
  panes.className = "rsi-workbench-panes";
  panes.append(leftAside, mainArea, panelArea, inspectorSize.divider, rightAside);
  shell.append(panes, bottom.element, drawerScrim, overlayOutlet);
  root.replaceChildren(shell);
  bottom.show(true);
  showOverlay(true);

  const topbar = doc.createElement("header");
  topbar.className = "rsi-topbar";
  topbar.dataset.rsiDragRegion = "deep";
  const unsubTitlebarDrag = typeof bridge.bindTitlebarDrag === "function" ? bridge.bindTitlebarDrag(topbar) : () => {};
  const conversationHeading = doc.createElement("h1");
  conversationHeading.id = "rsi-conversation-heading";
  conversationHeading.dir = "auto";
  const renameTitle = doc.createElement("button");
  renameTitle.type = "button";
  renameTitle.className = "rsi-session-rename";
  renameTitle.title = t("rename.title");
  renameTitle.onclick = renameActiveSession;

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
    openRenameSession(shell, controller, activeSessionId, isCompositionKey);
  }

  function renderConversationTitle() {
    const summary = activeSummary();
    const title = conversationTitle(summary?.title ?? null, summary?.draftKind);
    if (summary?.draftKind) {
      if (conversationHeading.firstChild === renameTitle || conversationHeading.textContent !== title) conversationHeading.textContent = title;
    } else {
      if (renameTitle.textContent !== title) renameTitle.textContent = title;
      if (conversationHeading.firstChild !== renameTitle) conversationHeading.replaceChildren(renameTitle);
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
  trajectoryTools.append(trajectoryFilter, filterStatus);
  let trajectoryQuery: RegExp | undefined;

  const surfaceStrip = doc.createElement("section");
  surfaceStrip.className = "rsi-surface-strip";
  surfaceStrip.dataset.slot = "session.surfaces.transcript_card";
  surfaceStrip.hidden = true;

  const interactionZone = doc.createElement("div");
  interactionZone.className = "rsi-interactions";
  interactionZone.hidden = true;

  const composerForm = doc.createElement("form");
  composerForm.className = "rsi-composer";
  composerForm.dataset.composerCard = "true";
  const attachmentStrip = doc.createElement("div");
  attachmentStrip.className = "rsi-attachments";
  const uploadStatus = doc.createElement("small");
  uploadStatus.className = "rsi-upload-status";
  uploadStatus.setAttribute("role", "status");
  const autocompleteBox = doc.createElement("div");
  autocompleteBox.className = "rsi-autocomplete";
  autocompleteBox.hidden = true;

  const promptInput = doc.createElement("textarea");
  promptInput.className = "rsi-composer-input";
  promptInput.rows = 2;
  promptInput.name = "prompt";

  const fileInput = doc.createElement("input");
  fileInput.type = "file";
  fileInput.hidden = true;
  fileInput.addEventListener("change", () => {
    const selected = fileInput.files?.[0];
    if (selected) {
      void controller.attachFile(selected);
      fileInput.value = "";
    }
  });

  const composerControls = doc.createElement("div");
  composerControls.className = "rsi-composer-bar";

  const leftComposerActions = doc.createElement("div");
  leftComposerActions.className = "rsi-composer-group";

  const attachBtn = doc.createElement("button");
  attachBtn.type = "button";
  attachBtn.className = "rsi-composer-icon";
  attachBtn.append(icon(doc, "add"));
  attachBtn.dataset.action = "attach-file";
  attachBtn.addEventListener("click", () => fileInput.click());

  let effortModel: ModelRefWire | undefined;
  const effortSelect = doc.createElement("select");
  effortSelect.className = "rsi-select";
  effortSelect.dataset.action = "select-effort";

  const scopeSelect = doc.createElement("select");
  scopeSelect.className = "rsi-select";
  scopeSelect.dataset.action = "select-model-scope";

  const modelMenu = doc.createElement("div");
  modelMenu.className = "rsi-model-menu";
  modelMenu.popover = "auto";
  const modelStatus = doc.createElement("p");
  modelStatus.className = "rsi-muted-note";
  modelStatus.setAttribute("role", "status");
  modelMenu.append(modelStatus);
  const searchableModelPicker = createSearchableModelPicker({
    doc,
    onSelect: ref => {
      applyComposerModelChange(ref, null);
    },
  });
  modelMenu.append(searchableModelPicker.container);
  const modelButton = doc.createElement("button");
  modelButton.type = "button";
  modelButton.className = "rsi-btn-ghost rsi-model-trigger";
  modelButton.dataset.action = "model-options";
  modelButton.popoverTargetElement = modelMenu;
  const modelFields = [effortSelect, scopeSelect].map(select => {
    const label = doc.createElement("label");
    const name = doc.createElement("span");
    label.append(name, select);
    modelMenu.append(label);
    return name;
  });

  const configureModelBtn = doc.createElement("button");
  configureModelBtn.type = "button";
  configureModelBtn.className = "rsi-btn-ghost";
  modelMenu.append(configureModelBtn);

  const applyComposerModelChange = (model: ModelRefWire, effort: string | null) => {
    const activeSessionId = controller.store.getSnapshot().activeSessionId;
    const effectiveScope = !activeSessionId ? "default" : modelScope;
    if (effectiveScope === "turn") {
      controller.setTurnModelOverride({ model, reasoning_effort: effort });
    } else if (effectiveScope === "default") {
      controller.setTurnModelOverride(null);
      void controller.setup.setDefaultConversationModel(model, effort).then(ok => {
        if (!ok && controller.setup.store.getSnapshot().lastDiagnostic) {
          controller.store.setState(s => ({
            ...s,
            lastError: controller.setup.store.getSnapshot().lastDiagnostic,
          }));
        }
      });
    } else {
      controller.setTurnModelOverride(null);
      void controller.selectSessionModel({ model, reasoning_effort: effort });
    }
  };

  effortSelect.addEventListener("change", () => {
    if (effortModel) applyComposerModelChange(effortModel, effortSelect.value || null);
  });
  scopeSelect.addEventListener("change", () => {
    const val = scopeSelect.value;
    modelScope = val === "turn" || val === "default" ? val : "session";
    if (modelScope !== "turn") {
      controller.setTurnModelOverride(null);
    }
    renderModelOptions();
  });

  const goalBar = createGoalBar(doc, controller.mux, slots, () => promptInput.focus());
  const statistics = createUsageControls(doc, slots);
  const inputDock = doc.createElement("div");
  const showInputDock = slotList<string>(inputDock, slots, "conversation.input.dock",
    (item, host) => slots.mountContribution(item, host, `input-dock:${item.pluginId}:${item.id}`), "div");
  const composerPluginOutlet = doc.createElement("div");
  composerPluginOutlet.className = "rsi-composer-group";
  const showComposerSlots = slotList<string | null>(composerPluginOutlet, slots, "conversation.composer.toolbar",
    (item, host) => slots.mountContribution(item, host, `composer:${item.pluginId}:${item.id}`));
  const footerOutlet = doc.createElement("div");
  const showFooterSlots = slotList<boolean>(footerOutlet, slots, "sidebar.footer.action",
    (item, host, wide) => slots.mountContribution(item, host, `footer:${item.pluginId}:${item.id}`, {wide}, "root"));
  const settingsBtn = doc.createElement("button");
  settingsBtn.type = "button";
  settingsBtn.className = "rsi-btn-ghost rsi-full";
  settingsBtn.dataset.action = "open-settings";
  settingsBtn.onclick = openSettings;
  const settingsLabel = doc.createTextNode("");
  settingsBtn.append(icon(doc, "settings"), settingsLabel);
  const expandedSettings = {wide: true};
  const railSettings = {wide: false};
  const settingsSlot = singleRootSlot(slots, "sidebar.settings", doc.createElement("div"), settingsBtn, expandedSettings);
  const pluginTabs = new Map<string, RegisteredSlotContribution>();
  const readPluginTabs = () => {
    pluginTabs.clear();
    for (const item of slots.contributionsFor("sidebar.right.tab")) {
      const key = pluginDockKey(item.pluginId, item.id);
      if (!pluginTabs.has(key)) pluginTabs.set(key, item);
    }
  };
  interface MountedRightPluginState {
    key: string;
    pluginId: string;
    contributionId: string;
    generationId: string;
    renderFn: RegisteredSlotContribution["render"];
    sessionId: string | null;
    headerTitleEl: HTMLElement;
    headerCloseBtn: HTMLButtonElement;
    contentEl: HTMLElement;
    containerEl: HTMLElement;
    dispose: () => void;
  }
  let mountedRightPlugin: MountedRightPluginState | null = null;
  const unmountRightPlugin = () => {
    if (!mountedRightPlugin) return;
    const prev = mountedRightPlugin;
    mountedRightPlugin = null;
    prev.dispose();
  };

  const permissionPresets = createPermissionPresets(doc, (mode, revision) =>
    controller.executeSessionCommand("rsi.permission.select", mode, revision));

  leftComposerActions.append(
    attachBtn,
    permissionPresets.button,
    permissionPresets.menu,
    composerPluginOutlet,
    fileInput,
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
  sendBtn.type = "submit";
  sendBtn.className = "rsi-composer-icon rsi-send";
  sendBtn.append(icon(doc, "arrow-up"));
  sendBtn.dataset.action = "send-prompt";

  const alternateSend = doc.createElement("button");
  alternateSend.type = "submit";
  alternateSend.className = "rsi-btn";
  alternateSend.dataset.action = "alternate-send";
  alternateSend.hidden = true;

  const conversationBody = doc.createElement("div");
  conversationBody.className = "rsi-conversation-body";

  const imageLightbox = createImageLightbox(doc);
  shell.addEventListener("click", event => {
    const trigger = event.target instanceof Element
      ? event.target.closest<HTMLElement>('[data-action="open-lightbox"]')
      : null;
    if (!trigger) return;
    const src = trigger.dataset.lightboxSrc ?? trigger.querySelector("img")?.getAttribute("src") ?? "";
    if (!src) return;
    const alt = trigger.dataset.lightboxAlt ?? trigger.querySelector("img")?.getAttribute("alt") ?? "";
    imageLightbox.open(src, alt);
  });

  let activeTelemetry: SessionMetrics | null = null;
  let panelDetails: SessionPanelDetails | undefined;
  let panelAbort: AbortController | undefined;
  let telemetryAbort: AbortController | undefined;
  let lastDurableTurns: readonly AssembledTurn[] = [];
  let syncingStagePanels = false;
  const manualDisclosures = new Map<string, boolean>();
  let foldRevision = 0;

  const getStageWidth = () => {
    const rect = typeof conversationBody.getBoundingClientRect === "function"
      ? conversationBody.getBoundingClientRect()
      : null;
    if (rect && rect.width > 0) return rect.width;
    return conversationBody.clientWidth || 1200;
  };

  let syncStagePanels = () => {};

  const readingWidth = createReadingWidthController({
    doc,
    stage: conversationBody,
    scrollPort: transcript,
    onWidthChange: () => syncStagePanels(),
  });

  const childChat = createChildChat(controller, slots, dock);
  const sessionPanel = createSessionPanel({
    doc,
    activitySlots: composition.handles,
    onSelectSubagent: id => { void controller.selectSession(id); },
    onInspectSubagent(id, label) {
      const parent = controller.store.getSnapshot().activeSessionId;
      if (parent) childChat.open(parent, id, label);
    },
    onSelectFoldMode: mode => {
      controller.preferences.setDisplay("transcript_view", mode);
    },
    onEndInsetChange: inset => {
      readingWidth.setEndInset(inset);
      if (inset > 0) conversationBody.dataset.panelDocked = "true";
      else delete conversationBody.dataset.panelDocked;
    },
    onOpenRequest: () => {
      void refreshPanelDetails();
    },
    readMcpSummary: signal => controller.readMcpSummary(signal),
  });

  const jumpToTurn = (turn: AssembledTurn) => {
    const existing = transcript.querySelector<HTMLElement>(
      `[data-entry-id="${CSS.escape(turn.anchorEntryId)}"]`,
    );
    if (existing) {
      existing.scrollIntoView?.({ block: "start", behavior: "auto" });
      turnOutline.setActiveTurn(turn.turnNumber);
      return;
    }
    const maxScroll = Math.max(0, transcript.scrollHeight - transcript.clientHeight);
    if (lastDurableTurns.length > 1 && maxScroll > 0) {
      const ratio = (turn.turnNumber - 1) / Math.max(1, lastDurableTurns.length - 1);
      transcript.scrollTop = Math.round(ratio * maxScroll);
      turnOutline.setActiveTurn(turn.turnNumber);
      if (typeof requestAnimationFrame === "function") {
        requestAnimationFrame(() => {
          const mounted = transcript.querySelector<HTMLElement>(
            `[data-entry-id="${CSS.escape(turn.anchorEntryId)}"]`,
          );
          mounted?.scrollIntoView?.({ block: "start", behavior: "auto" });
        });
      }
    }
  };

  const turnOutline = createTurnOutlineRail({
    doc,
    stage: conversationBody,
    onJumpToTurn: jumpToTurn,
  });

  let turnScrollRaf: number | null = null;
  const syncActiveTurnFromScroll = () => {
    if (lastDurableTurns.length < 2 || controller.store.getSnapshot().viewMode !== "chat") return;
    const tRect = typeof transcript.getBoundingClientRect === "function"
      ? transcript.getBoundingClientRect()
      : null;
    if (!tRect || tRect.height <= 0) return;
    const nodes = transcript.querySelectorAll<HTMLElement>("[data-turn-number]");
    let found: number | null = null;
    for (const node of nodes) {
      const nRect = node.getBoundingClientRect();
      if (nRect.bottom >= tRect.top + 24) {
        const num = Number.parseInt(node.dataset.turnNumber ?? "", 10);
        if (Number.isFinite(num) && num >= 1) {
          found = num;
          break;
        }
      }
    }
    if (found !== null) turnOutline.setActiveTurn(found);
  };
  transcript.addEventListener("scroll", () => {
    if (lastDurableTurns.length < 2 || controller.store.getSnapshot().viewMode !== "chat") return;
    if (typeof requestAnimationFrame !== "function") {
      syncActiveTurnFromScroll();
      return;
    }
    if (turnScrollRaf !== null) return;
    turnScrollRaf = requestAnimationFrame(() => {
      turnScrollRaf = null;
      syncActiveTurnFromScroll();
    });
  }, { passive: true });

  const quotePreview = createQuotePreviewController({
    doc,
    stage: conversationBody,
    transcript,
    onQuotesChange: () => updateSendButton(),
  });

  rightComposerActions.append(sessionPanel.contextMeterPill, modelButton, modelMenu, stopBtn, sendBtn, alternateSend);
  composerControls.append(leftComposerActions, rightComposerActions);

  let recalledSeq: number | undefined;
  let replacingPrompt = false;
  let submittingCommand: CommandClaim | undefined;
  let updateSendButton = () => {};
  const edited = () => {
    recalledSeq = undefined;
    controller.store.getSnapshot().draft.text = promptInput.value;
    updateSendButton();
  };
  const suggestions = createRichComposer({
    doc,
    input: promptInput,
    list: autocompleteBox,
    lookupFiles: (query, signal) => controller.completeFileReferenceItems(query, signal),
    lookupSessions: query => {
      const snap = controller.store.getSnapshot();
      const needle = query.trim().toLowerCase();
      return snap.sessions.filter(item => {
        if (item.sessionId === snap.activeSessionId || item.archived || item.blank || item.draftKind) {
          return false;
        }
        if (!needle) return true;
        return Boolean(item.title && item.title.toLowerCase().includes(needle));
      });
    },
    lookupCommands: signal => controller.listSessionCommands(controller.store.getSnapshot().activeSessionId, signal),
    lookupSkills: signal => controller.listSessionSkills(controller.store.getSnapshot().activeSessionId, signal),
    getStagedReferences: () => controller.store.getSnapshot().draft.references.getSnapshot(),
    onCaptureSessionReference: async (sessionId, title) => {
      await controller.captureSessionReference(sessionId, title);
      updateSendButton();
    },
    onRemoveStagedReference: ref => {
      controller.removeStagedReference(ref);
      updateSendButton();
    },
    canSelectPermission: () => !permissionPresets.button.hidden && !permissionPresets.button.disabled,
    onExecuteBuiltinCommand: builtin => {
      if (builtin === "model") {
        modelButton.click();
      } else if (builtin === "permission") {
        permissionPresets.button.click();
      } else if (builtin === "compact") {
        void controller.compactActiveSession();
      } else if (builtin === "clear") {
        startSession();
      }
    },
    onExecuteBareCommand: (cmd, rev) => {
      if (cmd.id === "rsi.goal.command" && rev) goalBar.openEditor(rev);
      else void controller.executeSessionCommand(cmd.id, "", rev);
    },
    onEdited: edited,
  });

  updateSendButton = () => {
    const state = controller.store.getSnapshot();
    const {files, uploading} = state.draft.media.getSnapshot();
    const refs = state.draft.references.getSnapshot();
    const hasQuotes = quotePreview.getQuotes().length > 0;
    const hasClaim = Boolean(suggestions.getCommandClaim());
    sendBtn.disabled = submittingCommand !== undefined && submittingCommand === suggestions.getCommandClaim() || uploading > 0
      || (!files.length && !refs.length && !hasQuotes && !hasClaim && !/\S/.test(promptInput.value));
    alternateSend.hidden = !state.activeSessionRunning || sendBtn.disabled;
  };

  const planStrip = doc.createElement("div");
  planStrip.className = "rsi-plan-mode";
  const planLabel = doc.createElement("span");
  const leavePlan = doc.createElement("button");
  leavePlan.type = "button";
  leavePlan.className = "rsi-plan-chip";
  const planButtonLabel = doc.createTextNode("");
  leavePlan.append(planButtonLabel, icon(doc, "close"));
  planStrip.append(planLabel, leavePlan);
  const planOutlet = doc.createElement("div");
  const planSlot = composition.handles["conversation.input.plan"]?.mountOutlet(planOutlet, {fallback:planStrip});
  if (planSlot) planSlot.show(false);
  else { planOutlet.append(planStrip); planOutlet.hidden = true; }
  composerForm.append(
    planOutlet,
    quotePreview.quoteStrip,
    suggestions.tokenBar,
    attachmentStrip,
    uploadStatus,
    autocompleteBox,
    promptInput,
    composerControls,
  );
  const transcriptArea = doc.createElement("div");
  transcriptArea.className = "rsi-transcript-area";
  transcriptArea.append(transcript, sessionPanel.panel);
  conversationBody.append(transcriptArea, surfaceStrip, interactionZone, inputDock, composerForm,
    statistics.dock, statistics.popup);
  function syncStatistics() {
    const {activeSessionId, viewMode} = controller.store.getSnapshot();
    statistics.update(viewMode === "chat" ? activeSessionId : null, activeTelemetry,
      controller.preferences.displayStore.getSnapshot().performance_usage);
  }
  mainArea.append(topbar, errorBanner, trajectoryTools, conversationBody);

  syncStagePanels = () => {
    if (syncingStagePanels) return;
    syncingStagePanels = true;
    try {
      const state = controller.store.getSnapshot();
      const hasActive = Boolean(state.activeSessionId);
      const isChat = hasActive && state.viewMode === "chat" && !mainArea.classList.contains("rsi-new-conversation");
      readingWidth.setActive(isChat);
      const stageW = getStageWidth();
      const summaryItem = state.sessions.find(item => item.sessionId === state.activeSessionId);
      const activeWs = state.workspaces.find(w => w.id === state.activeWorkspaceId);
      const location = summaryItem?.workspaceCoordinates?.location ?? activeWs?.location ?? { kind: "local" as const };
      const cwd = summaryItem?.cwd || state.activeWorkspace || activeWs?.path || "/";
      sessionPanel.update(
        {
          sessionId: state.activeSessionId,
          viewMode: state.viewMode,
          cwd,
          location,
          workspacePluginCount: state.mountedWorkspacePlugins.length,
          activeSessionRunning: state.activeSessionRunning,
          foldMode: controller.preferences.displayStore.getSnapshot().transcript_view,
          telemetry: activeTelemetry,
          details: panelDetails,
        },
        stageW,
        readingWidth.getResolvedWidth(),
      );
      turnOutline.update(lastDurableTurns, stageW, isChat);
      syncStatistics();
    } finally {
      syncingStagePanels = false;
    }
  };

  async function refreshPanelDetails() {
    const sid = controller.store.getSnapshot().activeSessionId;
    if (!sid) return;
    panelAbort?.abort();
    const abort = panelAbort = new AbortController();
    const details = await controller.readSessionPanelDetails(sid, abort.signal);
    if (abort.signal.aborted) return;
    panelDetails = details;
    syncStagePanels();
  }

  async function refreshActiveTelemetry(sid: string) {
    telemetryAbort?.abort();
    const abort = telemetryAbort = new AbortController();
    const metrics = await controller.readSessionMetrics(sid, abort.signal);
    if (abort.signal.aborted) return;
    activeTelemetry = metrics;
    syncStagePanels();
  }

  const sessionSurfacesView = createSessionSurfacesCoordinator({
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

  const setDraft = (value: string) => {
    suggestions.close();
    promptInput.value = value;
    edited();
    suggestions.syncTokens();
  };
  const appendMentionPaths = (paths: readonly string[]) => {
    const clean = paths.map(p => p.trim()).filter(Boolean);
    if (!clean.length) return;
    const activeWorkspace = controller.store.getSnapshot().workspaces.find(
      w => w.id === controller.store.getSnapshot().activeWorkspaceId,
    );
    const wsRoot = activeWorkspace?.path?.replace(/[\\/]+$/, "");
    const mentions = clean.map(raw => {
      let display = raw;
      if (wsRoot && (raw === wsRoot || raw.startsWith(wsRoot + "/") || raw.startsWith(wsRoot + "\\"))) {
        const rel = raw.slice(wsRoot.length).replace(/^[\\/]+/, "");
        display = rel || ".";
      }
      return /\s/.test(display) ? `@"${display}"` : `@${display}`;
    });
    const cur = promptInput.value;
    const prefix = cur && !/\s$/.test(cur) ? " " : "";
    promptInput.value = `${cur}${prefix}${mentions.join(" ")} `;
    promptInput.dispatchEvent(new Event("input", { bubbles: true }));
    promptInput.focus();
  };

  const composerAddressable = () =>
    composerForm.isConnected &&
    panelArea.hidden &&
    !root.querySelector("dialog[open]");

  let composerDragDepth = 0;
  const setComposerDropActive = (active: boolean) => {
    if (active) composerForm.dataset.dropActive = "true";
    else delete composerForm.dataset.dropActive;
  };
  const resetComposerDrop = () => {
    composerDragDepth = 0;
    setComposerDropActive(false);
  };
  composerForm.addEventListener("dragenter", event => {
    if (!composerAddressable()) return;
    const hasFiles = event.dataTransfer?.types?.includes("Files") || Boolean(fileTransfers.getActive());
    if (!hasFiles) return;
    event.preventDefault();
    composerDragDepth += 1;
    setComposerDropActive(true);
  });
  composerForm.addEventListener("dragover", event => {
    if (!composerAddressable()) return;
    const hasFiles = event.dataTransfer?.types?.includes("Files") || Boolean(fileTransfers.getActive());
    if (!hasFiles) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
  });
  composerForm.addEventListener("dragleave", () => {
    composerDragDepth = Math.max(0, composerDragDepth - 1);
    if (composerDragDepth === 0) setComposerDropActive(false);
  });
  composerForm.addEventListener("drop", event => {
    resetComposerDrop();
    if (!composerAddressable()) return;
    const activeSid = controller.store.getSnapshot().activeSessionId;
    if (activeSid && fileTransfers.getActive()) {
      event.preventDefault();
      const token = fileTransfers.acceptDrop(activeSid);
      if (!token) return;
      appendMentionPaths([token.path]);
      return;
    }
    const files = event.dataTransfer?.files ? Array.from(event.dataTransfer.files) : [];
    if (!files.length) return;
    event.preventDefault();
    for (const file of files) {
      void controller.attachFile(file);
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
  const attachClipboardImagesOrFallback = (clipboardData: DataTransfer | null): boolean => {
    const files: File[] = [];
    if (clipboardData?.items) {
      for (const item of Array.from(clipboardData.items)) {
        if (item.kind !== "file") continue;
        const file = item.getAsFile();
        if (file) files.push(file);
      }
    }
    if (files.length > 0) {
      for (const file of files) {
        void controller.attachFile(file);
      }
      return true;
    }
    const hasText = Boolean(clipboardData?.getData("text/plain"));
    if (!hasText && bridge.isDesktop && typeof bridge.readClipboardImage === "function") {
      void bridge.readClipboardImage().then(img => {
        if (!img || !composerAddressable()) return;
        const buffer = img.bytes.slice().buffer;
        const blob = typeof File === "function"
          ? new File([buffer], "clipboard.png", { type: img.mediaType })
          : Object.assign(new Blob([buffer], { type: img.mediaType }), { name: "clipboard.png" });
        void controller.attachFile(blob);
      }).catch(() => {});
      return true;
    }
    return false;
  };
  promptInput.addEventListener("paste", event => {
    if (!composerAddressable()) return;
    if (attachClipboardImagesOrFallback(event.clipboardData)) {
      event.preventDefault();
    }
  });
  promptInput.addEventListener("input", event => {
    edited();
    if (replacingPrompt || (event as InputEvent).isComposing) suggestions.close();
    else void suggestions.refresh();
  });
  function recallPrompt(older: boolean): boolean {
    const {activeSessionId, draft, entries} = controller.store.getSnapshot();
    const value = promptInput.value;
    if (!activeSessionId || draft.submitting || promptInput.selectionStart !== value.length ||
        promptInput.selectionEnd !== value.length || (recalledSeq === undefined && (value !== "" || !older))) return false;
    const start = recalledSeq === undefined ? entries.length : entries.findIndex(row => row.factSeq === recalledSeq);
    if (start < 0) return false;
    const current = entries[start];
    const currentText = current?.promptText ?? current?.text;
    const step = older ? -1 : 1;
    let text = "";
    let seq: number | undefined;
    for (let i = start + step; i >= 0 && i < entries.length; i += step) {
      const row = entries[i]!;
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
  composerForm.addEventListener("submit", ev => {
    ev.preventDefault();
    if (sendBtn.disabled) return;
    const claim = suggestions.getCommandClaim();
    const state = controller.store.getSnapshot();
    if (claim) {
      const { files } = state.draft.media.getSnapshot();
      if (!claim.acceptsAttachments && files.length > 0) {
        controller.store.setState(s => ({
          ...s,
          lastError: t("composer.commandNoAttachments", { name: claim.name }),
        }));
        return;
      }
      const text = promptInput.value;
      submittingCommand = claim;
      updateSendButton();
      void controller.executeSessionCommand(claim.id, text.trim(), claim.revision, files).then(accepted => {
        if (submittingCommand === claim) submittingCommand = undefined;
        if (accepted) {
          if (files.length) state.draft.media.setState(s => ({...s, files:s.files.filter(file => !files.includes(file))}));
          if (suggestions.getCommandClaim() === claim) {
            suggestions.clearCommandClaim();
            if (promptInput.value === text) setDraft("");
          }
        }
        updateSendButton();
      });
      return;
    }
    const quotes = [...quotePreview.getQuotes()];
    const rawText = promptInput.value;
    const toSend = serializePromptWithQuotes(quotes, rawText);
    if (!state.activeSessionId && !state.activeWorkspaceId) {
      openWorkspacePicker(shell, controller, "blank", bridge);
      return;
    }
    quotePreview.clearQuotes();
    setDraft("");
    const delivery = submitDelivery(controller.preferences.store.getSnapshot().web,
      state.activeSessionRunning, ev.submitter === alternateSend);
    void controller.submitPrompt(toSend, delivery).then(outcome => {
      if (outcome.restoreText && controller.store.getSnapshot().draft === state.draft && !promptInput.value) {
        setDraft(rawText);
        for (const q of quotes) quotePreview.addQuote(q);
      }
    });
  });

  const renderUserMessage = createUserMessageRenderer();
  const readUserMessagePrefix = createUserMessagePrefixReader();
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
  const heroMark = singleRootSlot(slots, "conversation.hero.brand.mark", doc.createElement("span"), logo(34, 25), {size:34});
  const sidebarMark = singleRootSlot(slots, "sidebar.brand.mark", doc.createElement("span"), logo(24, 24), {size:24});
  const sidebarName = singleRootSlot(slots, "sidebar.brand.name", doc.createElement("strong"), doc.createTextNode(t("app.title")));
  const heroTitle = doc.createElement("span");
  const headingText = doc.createElement("span");
  const previewLabel = doc.createElement("small");
  heroTitle.append(headingText, previewLabel);
  emptyHeading.append(heroMark.element, heroTitle);
  const emptyWorkspace = doc.createElement("p");
  const workspaceChip = doc.createElement("label");
  workspaceChip.className = "rsi-workspace-chip";
  const blankWorkspace = doc.createElement("select");
  blankWorkspace.dataset.action = "select-blank-workspace";
  blankWorkspace.addEventListener("change", () => {
    if (blankWorkspace.value) {
      controller.selectWorkspace(blankWorkspace.value, "blank");
    } else {
      blankWorkspace.value = controller.store.getSnapshot().activeWorkspaceId ?? "";
      openWorkspacePicker(shell, controller, "blank", bridge);
    }
  });
  workspaceChip.append(icon(doc, "folder"), blankWorkspace);
  const chooseWorkspace = doc.createElement("button");
  chooseWorkspace.type = "button";
  chooseWorkspace.className = "rsi-btn-ghost";
  chooseWorkspace.dataset.action = "choose-workspace";
  chooseWorkspace.addEventListener("click", () => openWorkspacePicker(shell, controller, "blank", bridge));
  const preset = agentPresetPicker(doc, controller);
  const blankChoices = doc.createElement("div");
  blankChoices.className = "rsi-blank-choices";
  blankChoices.append(chooseWorkspace, workspaceChip, preset.button, preset.menu);
  emptyPlaceholderEl.append(emptyHeading, emptyWorkspace, blankChoices);
  const renderBlankWorkspaceOptions = () => {
    const state = controller.store.getSnapshot();
    if (state.activeSessionId) return;
    fillWorkspaceOptions(blankWorkspace, state.workspaces, state.activeWorkspaceId);
    const add = doc.createElement("option");
    add.value = "";
    add.textContent = t("workspace.add");
    blankWorkspace.append(add);
    blankWorkspace.setAttribute("aria-label", t("workspace.choose"));
  };

  let composing = false;
  let compositionEnded = false;
  const isCompositionKey = (event: KeyboardEvent) =>
    composing || compositionEnded || event.isComposing || event.keyCode === 229;
  const toggleShortcuts = () => toggleKeyboardShortcuts(shell, shortcuts, isCompositionKey);
  const shortcutButton = doc.createElement("button");
  shortcutButton.id = "rsi-edit-shortcuts";
  shortcutButton.type = "button";
  shortcutButton.className = "rsi-btn";
  shortcutButton.onclick = toggleShortcuts;
  const removeWorkflowRun = registerWorkflowRun(slots, controller.mux, childChat.open);
  const removeGeneralSettings = registerGeneralSettings(slots, shortcutButton, controller);
  let removeRemoteSettings = registerRemoteSettings(slots, controller.mux, bridge);
  let removePresetSettings: (() => void) | undefined;
  function syncPresetSettings() {
    if (controller.setup.store.getSnapshot().allowed) {
      removePresetSettings = registerPresetSettings(slots, controller.setup);
    } else {
      removePresetSettings?.();
      removePresetSettings = undefined;
    }
  }
  syncPresetSettings();
  const settingsDialog = createSettingsDialogController(doc, shell, controller, slots, () => {
    const opener = shell.querySelector<HTMLElement>(`[data-action="${settingsOpener}"]`);
    if (opener?.checkVisibility()) opener.focus();
    else if (panelArea.hidden) promptInput.focus();
    else panelArea.querySelector<HTMLElement>("h1")?.focus();
  });
  const removePluginSettingsLink = registerPluginSettingsLink(slots, () => {
    settingsDialog.close();
    openPanel("plugins");
    activePanel?.showInstalled?.();
  });

  modelButton.addEventListener("click", () => {
    if (modelButton.popoverTargetElement) return;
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
    opener.removeAttribute("aria-current");
    panelArea.hidden = true;
    mainArea.hidden = false;
    heroMark.show(mainArea.classList.contains("rsi-new-conversation"));
    workspaceBrowser.updateSelection();
    renderRightDock();
    if (focus) (opener.checkVisibility() ? opener : panels.more.checkVisibility() ? panels.more : promptInput).focus();
  }
  function openPanel(kind: "plugins" | "schedules") {
    actionCards.closePage();
    clearHistorySearch();
    const opener = panels[kind];
    if (dock.store.getSnapshot().isCompactViewport) dock.closeCompactDrawers();
    if (activePanel?.opener === opener) {
      panelArea.querySelector("h1")?.focus();
      return;
    }
    activePanel?.dispose();
    activePanel?.opener.removeAttribute("aria-current");
    mainArea.hidden = true;
    heroMark.show(false);
    panelArea.className = "rsi-pane-main rsi-" + kind;
    panelArea.setAttribute("aria-labelledby", "rsi-" + kind + "-title");
    panelArea.hidden = false;
    opener.setAttribute("aria-current", "page");
    workspaceBrowser.updateSelection();
    renderRightDock();
    const close = () => showConversation(true);
    const mounted = kind === "plugins" ? mountPluginWorkspace(panelArea, controller, close)
      : mountScheduleWorkspace(panelArea, controller.mux, navigationToggle(false), close, startDraftWith, id => {
        showConversation();
        void controller.selectSession(id);
        promptInput.focus();
      });
    activePanel = {opener, ...mounted};
  }
  function startDraftWith(prompt: string) {
    showConversation();
    const state = controller.store.getSnapshot();
    if (state.activeSessionId) controller.selectWorkspace(state.activeWorkspaceId, "blank");
    const draft = controller.store.getSnapshot().draft.text;
    setDraft((draft ? draft + "\n\n" : "") + prompt);
    if (dock.store.getSnapshot().isCompactViewport) dock.closeCompactDrawers();
    promptInput.focus();
  }
  function startSession() {
    clearHistorySearch();
    showConversation();
    const workspace = controller.store.getSnapshot().activeWorkspaceId;
    if (workspace) void controller.startNewSession(workspace);
    else openWorkspacePicker(shell, controller, "create", bridge);
  }
  function openSettings() {
    settingsOpener = "open-settings";
    settingsDialog.open();
  }
  function addWorkspaceDirectory() {
    openWorkspacePicker(shell, controller, "recent", bridge);
  }
  const workspaceActions = doc.createElement("div");
  workspaceActions.className = "rsi-workspace-actions";
  let historySearch: ReturnType<typeof createHistorySearch> | undefined;
  function clearHistorySearch() {
    if (!historySearch) return;
    historySearch.dispose();
    historySearch.element.remove();
    historySearch = undefined;
    workspaceActions.hidden = false;
    workspaceBrowser.root.hidden = false;
  }
  function searchConversations() {
    if (historySearch) {
      historySearch.focus();
      return;
    }
    shell.querySelector(".rsi-archive-notice")?.remove();
    const opener = doc.activeElement instanceof HTMLElement ? doc.activeElement : null;
    const expand = !dock.store.getSnapshot().leftOpen;
    if (expand) dock.toggleLeft();
    historySearch = createHistorySearch(doc, controller, selected => {
      clearHistorySearch();
      const {isCompactViewport} = dock.store.getSnapshot();
      if (expand || (selected && isCompactViewport)) dock.toggleLeft();
      if (selected) {
        showConversation();
        promptInput.focus();
      } else {
        const previous = opener?.isConnected ? opener : findSidebarControl(leftAside, opener);
        (previous ?? leftAside.querySelector<HTMLElement>('[data-action="search-history"]') ?? promptInput).focus({preventScroll:true});
      }
    });
    workspaceActions.hidden = true;
    workspaceBrowser.root.hidden = true;
    workspaceActions.after(historySearch.element);
    historySearch.focus();
  }
  const renderDrawerScrim = () => {
    const dockState = dock.store.getSnapshot();
    const open = dockState.isCompactViewport && (dockState.leftOpen || (panelArea.hidden && dockState.rightOpen));
    if (drawerScrim.hidden === !open) return;
    drawerScrim.hidden = !open;
    bottom.element.inert = open;
    panelArea.inert = open;
  };

  const toggleNavigation = () => {
    dock.toggleLeft();
    [...shell.querySelectorAll<HTMLButtonElement>('[data-action="toggle-navigation"]')]
      .find(button => button.checkVisibility())?.focus();
  };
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

  const archive = createArchiveAction(shell, controller);
  const workspaceBrowser = createWorkspaceBrowser(doc, controller, () => {
    showConversation();
    if (dock.store.getSnapshot().isCompactViewport) dock.closeCompactDrawers();
  }, archive, () => Boolean(panelArea.hidden));
  const panels = sidebarPanels(doc, slots, () => openPanel("plugins"), () => openPanel("schedules"),
    () => startDraftWith(t("nav.pluginPrompt")), panelArea.id);
  const connBadge = doc.createElement("span");
  connBadge.className = "rsi-status-dot";
  function showConnection(connected: boolean) {
    connBadge.classList.toggle("is-online", connected);
    connBadge.title = t(connected ? "status.connected" : "status.reconnecting");
  }
  const newBtn = doc.createElement("button");
  newBtn.type = "button";
  newBtn.className = "rsi-btn rsi-new-session";
  newBtn.dataset.action = "new-session";
  const newSessionLabel = doc.createElement("span");
  const newSessionKeys = doc.createElement("kbd");
  newSessionKeys.setAttribute("aria-hidden", "true");
  newBtn.append(icon(doc, "plus"), newSessionLabel, newSessionKeys);
  newBtn.addEventListener("click", startSession);
  const logoutBtn = doc.createElement("button");
  logoutBtn.type = "button";
  logoutBtn.className = "rsi-btn-ghost rsi-full";
  logoutBtn.dataset.action = "logout";
  const logoutStatus = doc.createElement("p");
  logoutStatus.className = "rsi-muted-note";
  logoutStatus.setAttribute("role", "alert");
  logoutStatus.hidden = true;
  logoutBtn.onclick = async () => {
    logoutBtn.disabled = true;
    logoutStatus.hidden = true;
    try {
      const deviceId = controller.mux.deviceId ??
        (await controller.mux.bootstrapIdentity().catch(() => undefined))?.deviceId;
      const headers: Record<string, string> = { "x-rsi-csrf": "1" };
      if (deviceId) headers["x-rsi-expected-device"] = deviceId;
      const response = await fetch("/api/v2/logout", {method:"POST", credentials:"same-origin", headers});
      if (response.ok) {
        location.replace("/");
        return;
      }
    } catch { /* The listener may have received the request before the connection closed. */ }
    logoutBtn.disabled = false;
    logoutStatus.hidden = false;
    if (doc.activeElement === doc.body) logoutBtn.focus();
  };
  const renderSidebarFrame = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();
    if (!dockState.leftOpen) clearHistorySearch();
    const rail = !dockState.isCompactViewport && !dockState.leftOpen;
    leftAside.hidden = dockState.isCompactViewport && !dockState.leftOpen;
    leftAside.classList.toggle("is-rail", rail);
    panels.unmountActions();
    leftAside.replaceChildren();
    renderDrawerScrim();
    if (leftAside.hidden) {
      showFooterSlots(undefined);
      settingsSlot.show(false);
      sidebarMark.show(false);
      sidebarName.show(false);
      return;
    }

    const newSession = t("nav.newSession");
    newSessionLabel.textContent = newSession;
    newBtn.title = newSession;
    newBtn.setAttribute("aria-label", newSession);

    settingsBtn.title = t("nav.settings");
    settingsBtn.setAttribute("aria-label", settingsBtn.title);
    settingsLabel.data = rail ? "" : settingsBtn.title;
    const searchBtn = doc.createElement("button");
    searchBtn.type = "button";
    searchBtn.className = "rsi-btn-ghost";
    searchBtn.dataset.action = "search-history";
    searchBtn.title = t("history.title");
    searchBtn.setAttribute("aria-label", searchBtn.title);
    searchBtn.append(icon(doc, "search"));
    searchBtn.addEventListener("click", searchConversations);
    const footer = doc.createElement("div");
    footer.className = "rsi-sidebar-footer";
    footer.append(footerOutlet, settingsSlot.element);
    if (rail) {
      const expand = navigationToggle(false);
      expand.prepend(sidebarMark.element);
      leftAside.append(expand, newBtn, panels.root, searchBtn, footer);
      settingsSlot.show(true, railSettings);
      showFooterSlots(false);
      sidebarName.show(false);
      sidebarMark.show(true);
      return;
    }

    const brandBar = doc.createElement("div");
    brandBar.className = "rsi-brand-bar";
    showConnection(state.connected);
    brandBar.append(sidebarMark.element, sidebarName.element, connBadge);

    brandBar.append(navigationToggle(true));

    const heading = doc.createElement("h2");
    heading.className = "rsi-section-label";
    const options = doc.createElement("button");
    options.type = "button";
    options.className = "rsi-btn-ghost";
    options.dataset.action = "session-view-options";
    options.title = t("nav.viewOptions");
    options.setAttribute("aria-label", options.title);
    options.append(icon(doc, "sliders"));
    const menu = doc.createElement("div");
    menu.popover = "auto";
    menu.className = "rsi-directory-options";
    menu.setAttribute("role", "group");
    menu.setAttribute("aria-label", options.title);
    options.popoverTargetElement = menu;
    const grouping = doc.createElement("button");
    grouping.type = "button";
    grouping.dataset.action = "toggle-session-grouping";
    function updateGrouping() {
      const mode = workspaceBrowser.getGroupBy();
      heading.textContent = t(mode === "flat" ? "nav.sessionList" : "nav.workspaceList");
      grouping.dataset.groupMode = mode;
      grouping.textContent = t(mode === "flat" ? "nav.groupByWorkspace" : "nav.groupFlat");
    }
    updateGrouping();
    grouping.onclick = () => {
      menu.hidePopover();
      workspaceBrowser.setGroupBy(workspaceBrowser.getGroupBy() === "flat" ? "workspace" : "flat");
      updateGrouping();
    };
    const refreshSessions = doc.createElement("button");
    refreshSessions.type = "button";
    refreshSessions.dataset.action = "refresh-sessions";
    refreshSessions.textContent = t("tasks.refresh");
    refreshSessions.onclick = () => {
      menu.hidePopover();
      void controller.refreshRecentSessions("first");
    };
    menu.append(grouping, refreshSessions);
    menu.addEventListener("beforetoggle", event => {
      if (event.newState === "open") {
        const rect = options.getBoundingClientRect();
        menu.style.left = Math.max(8, rect.right - 208) + "px";
        menu.style.top = Math.min(rect.bottom + 4, window.innerHeight - 100) + "px";
      }
    });

    const addWorkspace = doc.createElement("button");
    addWorkspace.type = "button";
    addWorkspace.className = "rsi-btn";
    addWorkspace.dataset.action = "add-workspace";
    addWorkspace.title = t("workspace.add");
    addWorkspace.setAttribute("aria-label", t("workspace.add"));
    addWorkspace.append(icon(doc, "plus"));
    addWorkspace.addEventListener("click", addWorkspaceDirectory);
    workspaceActions.replaceChildren(heading, searchBtn, options, menu, addWorkspace);
    workspaceBrowser.render();
    const sessionContainer = workspaceBrowser.root;

    const disconnectLabel = t("nav.disconnect");
    logoutBtn.title = disconnectLabel;
    logoutBtn.setAttribute("aria-label", disconnectLabel);
    logoutBtn.replaceChildren(icon(doc, "sign-out"));
    logoutStatus.textContent = t("nav.logoutFailed");
    footer.append(logoutBtn, logoutStatus);
    leftAside.append(brandBar, newBtn, panels.root, workspaceActions, sessionContainer, footer);
    if (historySearch) workspaceActions.after(historySearch.element);
    settingsSlot.show(true);
    showFooterSlots(true);
    sidebarMark.show(true);
    sidebarName.show(true);
  };
  const renderLeftSidebar = (directoryOnly = false) => {
    const directory = workspaceBrowser.root;
    if (directoryOnly && !leftAside.contains(directory)) return;
    const region = directoryOnly ? directory : leftAside;
    const scrollTop = directory.scrollTop;
    const focused = doc.activeElement instanceof HTMLElement && region.contains(doc.activeElement) ? doc.activeElement : null;
    if (directoryOnly) workspaceBrowser.render();
    else renderSidebarFrame();
    directory.scrollTop = scrollTop;
    (focused && leftAside.contains(focused) ? focused : findSidebarControl(leftAside, focused))?.focus({preventScroll:true});
  };

  const toggleInspector = (tab?: RightDockTab) => {
    dock.toggleRight(tab);
    const launcher = topbar.querySelector<HTMLButtonElement>(".rsi-tools-trigger");
    if (launcher) {
      const next = dock.store.getSnapshot().rightOpen
        ? rightAside.querySelector<HTMLButtonElement>('[data-action="close-inspector"]')
        : launcher;
      next?.focus();
    }
  };

  const selectViewTab = () => {
    const { viewMode } = controller.store.getSnapshot();
    for (const tab of topbar.querySelectorAll<HTMLButtonElement>("[data-view-mode]")) {
      const selected = tab.dataset.viewMode === viewMode;
      tab.setAttribute("aria-selected", String(selected));
      tab.tabIndex = selected ? 0 : -1;
    }
  };

  const localLauncher = createLocalLauncher(controller.mux);
  const sessionOpenInApp = mountOpenInAppButton({
    doc,
    launcher: localLauncher,
    getTargetPath: () => controller.store.getSnapshot().activeSessionId ? controller.localSessionWorkspace ?? null : null,
    onStatus: message => {
      if (message) controller.store.setState(s => ({ ...s, lastError: message }));
    },
  });

  const jobsButton = doc.createElement("button");
  jobsButton.type = "button";
  jobsButton.className = "rsi-btn-ghost rsi-session-jobs";
  jobsButton.dataset.action = "open-session-jobs";
  jobsButton.onclick = () => {
    dock.selectRightTab({kind:"builtin", tab:"tasks"});
    rightAside.querySelector<HTMLElement>('[data-section="background-jobs"]')?.focus();
  };
  const teamMode = createTeamMode(doc, modelButton, () => {
    const state = controller.store.getSnapshot();
    return state.activeSessionRunning || (activeTelemetry?.sessionId === state.activeSessionId
      ? (activeTelemetry.attempts ?? 0) > 0 : Boolean(state.lastTerminalTurn));
  }, (enabled, revision) => controller.executeSessionCommand("rsi.team.mode", enabled, revision));
  modelMenu.append(teamMode.element);
  let observations: SessionObservations | undefined;
  function updatePermission() {
    permissionPresets.bind(observations);
    sessionPanel.setSandbox(observations?.permission.getSnapshot()?.value.sandbox ?? "");
  }
  function updateTeam() {
    teamMode.bind(observations);
    const board = observations?.team.getSnapshot()?.value;
    sessionPanel.setTeam(observations?.target, board?.enabled && board.total ? board : undefined);
  }
  let unsubscribeObservations: (() => void) | undefined;
  let leaving: SessionObservations | undefined;
  function updatePlanMode() {
    const active = Boolean(observations?.plan.getSnapshot());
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
    planButtonLabel.data = t("composer.planActive");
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
  function updateJobCount() {
    const count = observations?.jobs.getSnapshot()?.active.length ?? 0;
    if (!count && doc.activeElement === jobsButton) {
      topbar.querySelector<HTMLButtonElement>('[data-action="conversation-actions"]')?.focus();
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
      observations = sessionId ? observeSession(controller.mux, sessionId) : undefined;
      if (observations) {
        const stopJobs = observations.jobs.subscribe(updateJobCount);
        const stopPlan = observations.plan.subscribe(updatePlanMode);
        const stopTeam = observations.team.subscribe(updateTeam);
        const stopPermission = observations.permission.subscribe(updatePermission);
        const stopOwner = observations.owner.subscribe(() => {
          updatePlanMode();
          teamMode.bind(observations);
          permissionPresets.bind(observations);
        });
        unsubscribeObservations = () => { stopJobs(); stopPlan(); stopTeam(); stopPermission(); stopOwner(); };
      } else unsubscribeObservations = undefined;
      updatePlanMode();
      updateTeam();
      updatePermission();
    }
    return observations;
  }
  function syncObservations(state: WorkbenchModelState) {
    const scope = state.activeSummary?.draftKind ? "draft" : state.historyLoaded ? "published" : null;
    const current = observationsFor(state.activeSessionId);
    current?.setScope(state.connected ? scope : null);
    showInputDock(state.activeSessionId ?? undefined);
    goalBar.bind(state.connected && scope ? current : undefined);
  }

  const renderTopbar = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();

    syncObservations(state);
    updateJobCount();
    topbar.replaceChildren();
    const showNavigation = dockState.isCompactViewport && !dockState.leftOpen;
    if (state.activeSessionId) {
      const identity = doc.createElement("div");
      identity.className = "rsi-conversation-identity";
      if (showNavigation) identity.append(navigationToggle(false));
      renderConversationTitle();
      identity.append(conversationHeading, jobsButton);
      topbar.append(identity);
      mainArea.setAttribute("aria-labelledby", conversationHeading.id);
      const modeGroup = tabList(doc);
      modeGroup.className = "rsi-segmented";
      modeGroup.setAttribute("aria-label", t("view.tabs"));
      for (const mode of ["chat", "trajectory"] as const) {
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.id = `rsi-tab-${mode}`;
        btn.dataset.viewMode = mode;
        btn.setAttribute("role", "tab");
        btn.setAttribute("aria-controls", transcript.id);
        btn.className = "rsi-seg-btn";
        btn.textContent = t(`view.${mode}`);
        btn.addEventListener("click", () => {
          controller.store.setState(s => s.viewMode === mode ? s : { ...s, viewMode: mode });
        });
        modeGroup.appendChild(btn);
      }
      topbar.append(modeGroup);
      transcript.setAttribute("role", "tabpanel");
      transcript.tabIndex = 0;
      selectViewTab();
    } else {
      if (showNavigation) topbar.append(navigationToggle(false));
      mainArea.removeAttribute("aria-labelledby");
      transcript.removeAttribute("role");
      transcript.removeAttribute("aria-labelledby");
      transcript.tabIndex = -1;
    }

    const dockToggles = doc.createElement("div");
    dockToggles.className = "rsi-inspector-choices";
    dockToggles.popover = "auto";

    if (state.activeSessionId) {
      for (const fmt of ["markdown", "json"] as const) {
        const expBtn = doc.createElement("button");
        expBtn.type = "button";
        expBtn.className = "rsi-btn-ghost";
        expBtn.dataset.action = `export-${fmt}`;
        expBtn.textContent = `${t("view.export")} (${fmt === "markdown" ? "MD" : "JSON"})`;
        expBtn.addEventListener("click", () => {
          dockToggles.hidePopover();
          const win = doc.defaultView as (Window & {
            showSaveFilePicker?: (opts: Record<string, unknown>) => Promise<{
              createWritable(): Promise<BrowserExportWritable>;
            }>;
          }) | null;
          const picker = win?.showSaveFilePicker;
          void controller.exportActiveSession(fmt, {
            openWritable: typeof picker === "function" ? async suggestedName => {
              const handle = await picker.call(win, {
                suggestedName,
                types: [fmt === "json"
                  ? {description:"JSON Document", accept:{"application/json":[".json"]}}
                  : {description:"Markdown Document", accept:{"text/markdown":[".md"]}}],
              }).catch((error: unknown) => {
                if ((error as {name?: string} | null)?.name === "AbortError") return null;
                throw error;
              });
              return handle ? handle.createWritable() : null;
            } : undefined,
          });
        });
        dockToggles.appendChild(expBtn);
      }
    }

    for (const builtin of BUILTIN_RIGHT_DOCK_TABS) {
      const tab: RightDockTab = { kind: "builtin", tab: builtin };
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.dataset.dockTab = rightDockTabDatasetValue(tab);
      btn.className =
        dockState.rightOpen && rightDockTabEquals(dockState.rightTab, tab)
          ? "rsi-btn is-active"
          : "rsi-btn-ghost";
      btn.textContent = t(`dock.${builtin}`);
      btn.addEventListener("click", () => {
        toggleInspector(tab);
        const nowOpen = dock.store.getSnapshot().rightOpen;
        if (!nowOpen) return;
        if (builtin === "review") void controller.loadDiffReview();
        else if (builtin === "terminal") {
          const fitted = readPane?.tab === "terminal" ? readPane.fit?.() : undefined;
          void controller.openTerminal(fitted?.cols, fitted?.rows);
        }
      });
      dockToggles.appendChild(btn);
    }

    if (browserFeatureEnabled) {
      for (const bt of dockState.browserTabs) {
        const tab: RightDockTab = { kind: "browser", id: bt.id };
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.dataset.dockTab = rightDockTabDatasetValue(tab);
        btn.className =
          dockState.rightOpen && rightDockTabEquals(dockState.rightTab, tab)
            ? "rsi-btn is-active"
            : "rsi-btn-ghost";
        btn.title = bt.title;
        btn.textContent = truncateDockTabTitle(bt.title, 24);
        btn.addEventListener("click", () => {
          toggleInspector(tab);
        });
        dockToggles.appendChild(btn);
      }
      const newBrowserBtn = doc.createElement("button");
      newBrowserBtn.type = "button";
      newBrowserBtn.dataset.action = "new-browser-tab";
      newBrowserBtn.className = "rsi-btn-ghost";
      newBrowserBtn.textContent = t("dock.newBrowser");
      newBrowserBtn.addEventListener("click", () => {
        if (dockToggles.matches(":popover-open")) dockToggles.hidePopover();
        const id = dock.openBrowserTab();
        mountedBrowsers.get(id)?.handle.focusAddress();
      });
      dockToggles.appendChild(newBrowserBtn);
    }

    if (!bridge.isDesktop) {
      const toggleWebBrowser = doc.createElement("button");
      toggleWebBrowser.type = "button";
      toggleWebBrowser.dataset.action = "toggle-web-browser";
      toggleWebBrowser.className = "rsi-btn-ghost";
      toggleWebBrowser.textContent = t(
        browserFeatureEnabled ? "dock.disableBrowser" : "dock.enableBrowser",
      );
      toggleWebBrowser.addEventListener("click", () => {
        browserFeatureEnabled = !browserFeatureEnabled;
        writeWebSidebarBrowserEnabled(browserFeatureEnabled);
        if (!browserFeatureEnabled) {
          for (const [id, entry] of mountedBrowsers) {
            entry.handle.dispose();
            mountedBrowsers.delete(id);
            dock.closeBrowserTab(id);
          }
        }
        renderTopbar();
        renderRightDock();
      });
      dockToggles.appendChild(toggleWebBrowser);
    }

    for (const [key, item] of pluginTabs) {
      const tab: RightDockTab = { kind: "plugin", key };
      const rawTitle = (item.title ?? item.id).trim() || item.id;
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.dataset.dockTab = rightDockTabDatasetValue(tab);
      btn.dataset.pluginId = item.pluginId;
      btn.title = rawTitle;
      btn.className =
        dockState.rightOpen && rightDockTabEquals(dockState.rightTab, tab)
          ? "rsi-btn is-active"
          : "rsi-btn-ghost";
      btn.textContent = truncateDockTabTitle(rawTitle, 24);
      btn.addEventListener("click", () => {
        toggleInspector(tab);
      });
      dockToggles.appendChild(btn);
    }

    const tools = doc.createElement("button");
    tools.type = "button";
    tools.className = "rsi-btn-ghost rsi-tools-trigger";
    tools.dataset.action = state.activeSessionId ? "conversation-actions" : "workspace-tools";
    tools.title = t(state.activeSessionId ? "view.moreActions" : "dock.tools");
    tools.setAttribute("aria-label", tools.title);
    tools.append(icon(doc, state.activeSessionId ? "more" : "sidebar"));
    dockToggles.firstElementChild?.setAttribute("autofocus", "");
    tools.popoverTargetElement = dockToggles;
    if (state.activeSessionId) {
      sessionOpenInApp.refresh();
      const topbarActions = doc.createElement("div");
      topbarActions.className = "rsi-topbar-actions";
      topbarActions.append(sessionOpenInApp.element, sessionPanel.toggleButton, tools);
      topbar.append(topbarActions, dockToggles);
    } else {
      topbar.append(tools, dockToggles);
    }
  };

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
    updateSendButton();
  };
  const unsubComposer = controller.preferences.store.subscribe(() => {
    syncLocale();
    renderSubmission();
  });
  const unsubDisplay = controller.preferences.displayStore.subscribe(() => {
    foldRevision += 1;
    renderTranscript(false, false, true);
    sessionPanel.setFoldMode(controller.preferences.displayStore.getSnapshot().transcript_view);
    syncStatistics();
  });
  const renderComposerLabels = () => {
    autocompleteBox.setAttribute("aria-label", t("composer.fileSuggestions"));
    promptInput.placeholder = t("composer.placeholder");
    promptInput.setAttribute("aria-label", t("composer.input"));
    stopBtn.textContent = t("composer.cancel");
    renderSubmission();
  };

  const renderModelOptions = (open = modelMenu.matches(":popover-open")) => {
    const state = controller.store.getSnapshot();
    const setupSnap = controller.setup.store.getSnapshot();
    const configuredModels = setupSnap.configuredModels;
    const effectiveSelection =
      state.turnModelOverride ??
      state.sessionModelSelection ??
      (setupSnap.defaultModel
        ? {
            model: setupSnap.defaultModel,
            reasoning_effort: setupSnap.defaultReasoningEffort,
          }
        : null);
    const unavailable = state.turnModelOverride ? null : state.sessionModelUnavailableReason;
    const activeRouteKey = unavailable === null && effectiveSelection ? modelRouteKey(effectiveSelection.model) : "";
    const empty = configuredModels.length === 0;
    if (empty && unavailable === null && setupSnap.allowed) {
      if (modelMenu.matches(":popover-open")) modelMenu.hidePopover();
      modelButton.popoverTargetElement = null;
      modelButton.dataset.action = "configure-models";
      modelButton.textContent = modelButton.title = t("composer.model.configure");
    } else {
      modelButton.popoverTargetElement = modelMenu;
      modelButton.dataset.action = "model-options";
      modelButton.textContent = unavailable === null && effectiveSelection ? effectiveSelection.model.model : t("composer.model.choose");
      modelButton.title = activeRouteKey || t("composer.model.choose");
      if (!open) return;
      modelStatus.textContent = unavailable ?? (empty ? t("composer.model.empty") : "");
      modelStatus.hidden = !modelStatus.textContent;
      const selected = unavailable === null ? effectiveSelection?.model : null;
      effortModel = selected ? configuredModels.find(route =>
        route.deployment === selected.deployment && route.model === selected.model) : undefined;
      searchableModelPicker.update(
        configuredModels,
        effortModel ?? null,
        ref => controller.setup.cachedDescription(modelRouteKey(ref)),
      );
      configureModelBtn.hidden = !empty || !setupSnap.allowed;
      configureModelBtn.textContent = t("composer.model.configure");
      modelFields[0]!.textContent = t("composer.effort.label");
      modelFields[1]!.textContent = t("composer.scope.label");
      const desc = effortModel ? controller.setup.cachedDescription(activeRouteKey) : null;
      if (effortModel && !desc) void controller.setup.describeModel(effortModel);
      const supportedEfforts = desc?.profile?.reasoning_efforts?.supported ?? [];

      effortSelect.replaceChildren();
      effortSelect.hidden = supportedEfforts.length === 0;
      if (supportedEfforts.length > 0) {
        const defOpt = doc.createElement("option");
        defOpt.value = "";
        const defName = desc?.profile?.reasoning_efforts?.default;
        defOpt.textContent = defName
          ? `${t("composer.effort.default")} (${defName})`
          : t("composer.effort.default");
        defOpt.selected = !effectiveSelection?.reasoning_effort;
        effortSelect.appendChild(defOpt);
        for (const eff of supportedEfforts) {
          const opt = doc.createElement("option");
          opt.value = eff;
          opt.textContent = eff;
          opt.selected = effectiveSelection?.reasoning_effort === eff;
          effortSelect.appendChild(opt);
        }
      }

      if (!setupSnap.allowed && modelScope === "default") {
        modelScope = "session";
      }
      if (state.turnModelOverride && modelScope !== "turn") {
        modelScope = "turn";
      }
      scopeSelect.replaceChildren();
      scopeSelect.hidden = empty || !state.activeSessionId;
      const scopeChoices: Array<["session" | "turn" | "default", string]> = [
        ["session", "composer.scope.session"],
        ["turn", "composer.scope.turn"],
      ];
      if (setupSnap.allowed) {
        scopeChoices.push(["default", "composer.scope.default"]);
      }
      for (const [val, key] of scopeChoices) {
        const opt = doc.createElement("option");
        opt.value = val;
        opt.textContent = t(key);
        opt.selected = modelScope === val;
        scopeSelect.appendChild(opt);
      }
    }
  };

  modelMenu.addEventListener("beforetoggle", event => {
    if (event.newState === "open") {
      renderModelOptions(true);
    } else {
      teamMode.element.open = false;
      effortModel = undefined;
      searchableModelPicker.close();
      effortSelect.replaceChildren();
      scopeSelect.replaceChildren();
    }
  });

  let listedFiles: PublishedFileRef[] = [];
  const renderAttachments = () => {
    const { files, uploading } = controller.store.getSnapshot().draft.media.getSnapshot();
    attachBtn.title = uploading > 0 ? t("composer.uploading") : t("composer.attach");
    attachBtn.setAttribute("aria-label", attachBtn.title);
    attachBtn.setAttribute("aria-busy", String(uploading > 0));
    const status = uploading ? t("composer.uploading") : "";
    if (uploadStatus.textContent !== status) uploadStatus.textContent = status;
    updateSendButton();
    if (files === listedFiles) return;
    let start = 0;
    while (start < files.length && files[start] === listedFiles[start]) start++;
    let oldEnd = listedFiles.length;
    let newEnd = files.length;
    while (oldEnd > start && newEnd > start && listedFiles[oldEnd - 1] === files[newEnd - 1]) {
      oldEnd--;
      newEnd--;
    }
    for (let i = oldEnd; i > start; i--) attachmentStrip.children[i - 1]!.remove();
    const next = attachmentStrip.children.item(start);
    for (let i = start; i < newEnd; i++) {
      const att = files[i]!;
      const chip = doc.createElement("span");
      chip.className = "rsi-chip";
      chip.dataset.fileId = att.id;
      const previewUrl = controller.getAttachmentPreviewUrl(att.id);
      if (previewUrl) {
        const thumbBtn = doc.createElement("button");
        thumbBtn.type = "button";
        thumbBtn.className = "rsi-attachment-thumb";
        thumbBtn.dataset.action = "open-lightbox";
        thumbBtn.dataset.lightboxSrc = previewUrl;
        thumbBtn.dataset.lightboxAlt = att.name;
        thumbBtn.setAttribute("aria-label", `${t("lightbox.open")}: ${att.name}`);
        const thumbImg = doc.createElement("img");
        thumbImg.src = previewUrl;
        thumbImg.alt = att.name;
        thumbBtn.append(thumbImg);
        chip.append(thumbBtn);
      }
      const labelSpan = doc.createElement("span");
      const size = att.bytes < 1024 ? `${att.bytes} B` : `${Math.ceil(att.bytes / 1024)} KiB`;
      labelSpan.textContent = `${att.name} (${size})`;
      const rmBtn = doc.createElement("button");
      rmBtn.type = "button";
      rmBtn.className = "rsi-chip-remove";
      rmBtn.textContent = "×";
      rmBtn.setAttribute("aria-label", t("composer.removeAttachment", { name: att.name }));
      rmBtn.addEventListener("click", () => controller.removePendingAttachment(att));
      chip.append(labelSpan, rmBtn);
      attachmentStrip.insertBefore(chip, next);
    }
    listedFiles = files;
  };

  const renderErrorBanner = () => {
    const err = controller.store.getSnapshot().lastError;
    errorBanner.replaceChildren();
    if (!err) {
      errorBanner.hidden = true;
      return;
    }
    errorBanner.hidden = false;
    const msg = doc.createElement("span");
    msg.textContent = err;
    const dismissBtn = doc.createElement("button");
    dismissBtn.type = "button";
    dismissBtn.className = "rsi-btn-ghost";
    dismissBtn.textContent = t("status.dismissError");
    dismissBtn.addEventListener("click", () => controller.clearError());
    errorBanner.append(msg, dismissBtn);
  };

  const messageAction = (glyph: WorkbenchIcon, label: string, invoke: () => void) => {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-message-action";
    button.dataset.messageAction = glyph;
    button.title = label;
    button.setAttribute("aria-label", label);
    button.append(icon(doc, glyph));
    button.addEventListener("click", invoke);
    return button;
  };

  type TranscriptRow = {
    el: HTMLElement;
    entry: ConversationEntry;
    displayText?: string;
    stream?: ReturnType<typeof streamMarkdown>;
    hydrated?: boolean;
    showReasoning?: boolean;
    reasoningDisplayView?: TranscriptViewMode;
    renderedMode?: "chat" | "trajectory";
    renderedLocale?: string;
    detailsEl?: HTMLDetailsElement;
    bodyEl?: HTMLElement;
    tool?: ReturnType<typeof createToolDisclosure>;
    actions?: HTMLElement;
  };
  const copyCode = (code: string) => void bridge.copyText(code);
  const actionCards = createActionCards(panes, controller, copyCode, () => {
    openPanel("plugins");
    activePanel?.showProfile?.();
  });

  const addRecordToggle = (row: TranscriptRow, entry: ConversationEntry, toggle?: HTMLButtonElement) => {
    if (entry.role === "tool") return;
    const article = row.el;
    if (!toggle) {
      toggle = doc.createElement("button");
      toggle.className = "rsi-record-toggle";
      toggle.type = "button";
      toggle.setAttribute("aria-expanded", "false");
      toggle.addEventListener("click", function () {
        const expand = this.getAttribute("aria-expanded") !== "true";
        if (expand && !row.hydrated) {
          buildOrUpdateArticle(row, row.entry, "trajectory", false, true);
          const currentToggle = row.el.firstElementChild;
          if (currentToggle instanceof HTMLButtonElement && currentToggle.className === "rsi-record-toggle") {
            currentToggle.setAttribute("aria-expanded", "true");
          }
          return;
        }
        this.setAttribute("aria-expanded", String(expand));
      });
      toggle.append(doc.createElement("span"), doc.createElement("span"));
    }
    const limit = 160;
    let prefix: string;
    let continued: boolean;
    if (entry.role === "user") {
      if (row.hydrated) {
        // The mask renderer keeps the literal prefix before the first credential in a text node.
        const first = article.querySelector(".rsi-entry-body")?.firstChild;
        prefix = first instanceof Text ? first.substringData(0, limit) : "";
        continued = !!first?.nextSibling || (first instanceof Text && first.length > limit);
      } else {
        ({ prefix, continued } = readUserMessagePrefix(entry.text, limit));
      }
    } else if (!entry.text) {
      const source = entry.reasoning || "";
      prefix = source.slice(0, limit);
      continued = source.length > limit;
    } else if (row.hydrated) {
      const source = renderedMarkdownPrefix(article.querySelector(".rsi-entry-body")!, limit + 1);
      prefix = source.slice(0, limit);
      continued = source.length > limit;
    } else if (!/[`*_[\]#|\\>\n-]/.test(entry.text)) {
      prefix = entry.text.slice(0, limit);
      continued = entry.text.length > limit;
    } else {
      renderSafeMarkdown(markdownPrefixScratch, entry.text.slice(0, 1024));
      const source = renderedMarkdownPrefix(markdownPrefixScratch, limit + 1);
      markdownPrefixScratch.replaceChildren();
      prefix = source.slice(0, limit);
      continued = source.length > limit;
    }
    toggle.firstElementChild!.textContent = t(`trajectory.${entry.role}`);
    toggle.lastElementChild!.textContent = prefix.replace(/[\uD800-\uDBFF]$/u, "").replace(/\s+/gu, " ").trim() + (continued ? "…" : "");
    article.prepend(toggle);
  };

  function reasoningBlock(reasoning: string) {
    const details = doc.createElement("details");
    details.className = "rsi-reasoning";
    const summary = doc.createElement("summary");
    summary.textContent = t("message.reasoning");
    const pre = doc.createElement("pre");
    pre.textContent = reasoning;
    details.append(summary, pre);
    return details;
  }

  const buildOrUpdateArticle = (
    row: TranscriptRow,
    entry: ConversationEntry,
    viewMode: "chat" | "trajectory",
    localeChanged = false,
    forceHydrate = false,
    showReasoning = false,
    turnNumber = 0,
    displayText?: string,
  ) => {
    const prevTurnId = row.entry.turnId;
    row.actions = undefined;
    row.displayText = displayText;
    row.entry = entry;
    row.showReasoning = showReasoning;
    row.renderedMode = viewMode;
    row.renderedLocale = localeStore.getSnapshot();
    const streaming = viewMode === "chat" && entry.role === "assistant" && entry.streaming && !entry.previewOnly;
    if (row.stream && streaming && !localeChanged && prevTurnId === entry.turnId) {
      row.stream(entry.text);
      return;
    }
    const article = row.el;
    article.className = `rsi-entry rsi-entry-${entry.role}`;
    article.dataset.entryId = entry.id;
    if (turnNumber > 0) {
      article.dataset.turnNumber = String(turnNumber);
    } else {
      delete article.dataset.turnNumber;
    }
    if (entry.turnId) {
      article.dataset.turnId = entry.turnId;
    } else {
      delete article.dataset.turnId;
    }

    if (streaming) {
      row.hydrated = true;
      row.detailsEl = undefined;
      const body = doc.createElement("div");
      body.className = "rsi-entry-body";
      body.dataset.textInteractionSource = "true";
      row.bodyEl = body;
      article.replaceChildren(body);
      row.stream = streamMarkdown(body, copyCode);
      row.stream(entry.text);
      return;
    }
    row.stream = undefined;
    const record = article.firstElementChild;
    const toggle = record instanceof HTMLButtonElement && record.className === "rsi-record-toggle" ? record : undefined;
    const toggleExpanded = toggle?.getAttribute("aria-expanded") === "true";

    if (viewMode === "trajectory" && entry.role !== "tool" && !entry.streaming && !forceHydrate && !toggleExpanded) {
      const toggleFocused = toggle !== undefined && toggle === doc.activeElement;
      row.hydrated = false;
      row.detailsEl = undefined;
      row.bodyEl = undefined;
      article.replaceChildren();
      addRecordToggle(row, entry, toggle);
      if (toggleFocused && toggle?.isConnected) toggle.focus({ preventScroll: true });
      return;
    }

    row.hydrated = true;
    const wasOpen = row.detailsEl?.open ?? false;
    const toolWasOpen = row.tool?.element.open ?? false;
    const toolSummaryFocused = !!row.tool && row.tool.element.firstElementChild === doc.activeElement;
    row.tool?.setMounted(false);
    const focusedAction = article.contains(doc.activeElement)
      ? (doc.activeElement as HTMLElement).dataset.messageAction : undefined;
    const toggleFocused = toggle !== undefined && toggle === doc.activeElement;
    article.replaceChildren();

    row.detailsEl = undefined;
    if (entry.reasoning && (viewMode === "trajectory" || showReasoning)) {
      const details = reasoningBlock(entry.reasoning);
      row.reasoningDisplayView = controller.preferences.displayStore.getSnapshot().transcript_view;
      details.open = viewMode === "chat" ? row.reasoningDisplayView === "verbose" : wasOpen;
      row.detailsEl = details;
      article.append(details);
    }

    const body = doc.createElement("div");
    body.className = "rsi-entry-body";
    body.dataset.textInteractionSource = "true";
    row.bodyEl = body;
    article.appendChild(body);
    if (entry.role === "user") {
      const { quotes, body: userText } = viewMode === "chat"
        ? splitLeadingBlockquotes(entry.text)
        : { quotes: [] as string[], body: entry.text };
      if (quotes.length > 0) {
        for (const q of quotes) {
          const bq = doc.createElement("blockquote");
          bq.className = "rsi-user-quote";
          bq.textContent = q;
          body.append(bq);
        }
        if (userText.trim()) {
          const textWrap = doc.createElement("div");
          textWrap.className = "rsi-user-body-text";
          renderUserMessage(textWrap, userText);
          body.append(textWrap);
        }
      } else {
        renderUserMessage(body, entry.text);
      }
      if (viewMode === "chat") {
        const seenThumbs = new Set<string>();
        for (const match of entry.text.matchAll(/\[([^\]\r\n]+)\]/g)) {
          const name = match[1]!;
          if (seenThumbs.has(name)) continue;
          const previewUrl = controller.getAttachmentPreviewByName(name);
          if (!previewUrl) continue;
          seenThumbs.add(name);
          const thumbBtn = doc.createElement("button");
          thumbBtn.type = "button";
          thumbBtn.className = "rsi-sent-image-thumb";
          thumbBtn.dataset.action = "open-lightbox";
          thumbBtn.dataset.lightboxSrc = previewUrl;
          thumbBtn.dataset.lightboxAlt = name;
          thumbBtn.setAttribute("aria-label", `${t("lightbox.open")}: ${name}`);
          const img = doc.createElement("img");
          img.src = previewUrl;
          img.alt = name;
          thumbBtn.append(img);
          body.append(thumbBtn);
        }
      }
      const actions = doc.createElement("div");
      actions.className = "rsi-entry-actions";
      clocks.append(actions, entry.timestampMs);
      const copy = messageAction("copy", t("message.copy"), () => void bridge.copyText(entry.text));
      copy.classList.add("rsi-copy-message");
      actions.append(copy);
      article.append(actions);
    } else if (entry.role === "tool") {
      row.tool = createToolDisclosure(doc, entry, composition.handles["tool.call.toolview"]);
      row.tool.element.open = toolWasOpen;
      body.append(row.tool.element);
      if (toolSummaryFocused) row.tool.element.querySelector("summary")?.focus({ preventScroll: true });
    } else {
      renderSafeMarkdown(body, displayText ?? entry.text, copyCode);
    }

    if (entry.previewOnly) {
      const note = doc.createElement("small");
      note.textContent = t("history.truncated");
      article.append(note);
    }
    if (entry.role === "tool" && entry.historicalSurface) {
      article.appendChild(renderHistoricalSurfaceEntry(doc, entry.historicalSurface));
    }

    if (entry.role === "assistant" && !entry.streaming) {
      const actions = doc.createElement("div");
      actions.className = "rsi-entry-actions";
      actions.append(messageAction("copy", t("message.copy"), () => void bridge.copyText(entry.text)));
      if (entry.factSeq && controller.store.getSnapshot().activeSessionId) {
        for (const [rating, glyph, label] of [
          ["positive", "thumb-up", "feedback.helpful"],
          ["negative", "thumb-down", "feedback.unhelpful"],
        ] as const) {
          const selected = entry.rating === rating;
          const button = messageAction(glyph, t(label), () => openMessageFeedback(root, controller, article, entry, rating));
          button.setAttribute("aria-pressed", String(selected));
          actions.append(button);
        }
      }

      const turnId = entry.turnId;
      if (turnId) {
        const forkBtn = messageAction("fork", t("view.fork"), () => void controller.forkThroughTurn(turnId));
        forkBtn.dataset.action = "fork-turn";
        actions.appendChild(forkBtn);
      }

      clocks.append(actions, entry.timestampMs);
      row.actions = actions;
      article.appendChild(actions);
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

  const makeTranscriptRows = (rowOptions: { enableFolding?: boolean; ownHistory?: boolean } = {}) => {
    const enableFolding = rowOptions.enableFolding === true;
    const root = doc.createElement("div");
    root.className = "rsi-transcript-rows";
    const MAX_RETAINED_ROWS = 96;
    const reconciledEntries = new Map<string, TranscriptRow>();
    const clearRows = () => {
      for (const row of reconciledEntries.values()) row.tool?.setMounted(false);
      reconciledEntries.clear();
    };
    let previous: ConversationEntry[] | undefined;
    let previousQuery: RegExp | undefined;
    let previousFoldRev = -1;
    let visible = 0;
    let activeLocale = localeStore.getSnapshot();
    let activeLocaleChanged = false;
    let activeModeChanged = false;
    let activeQuery: RegExp | undefined;
    let lastRunning = false;
    const tails = new WeakMap<HTMLElement, {tail: TurnTail; session: string | null; locale: LocaleCode}>();

    function renderTurnTail(actions: HTMLElement, tail?: TurnTail) {
      const previous = tails.get(actions);
      if (!tail && !previous) return;
      const state = controller.store.getSnapshot();
      const session = state.activeSessionId;
      const old = previous?.tail;
      const sameTurn = tail && previous && previous.session === session && previous.locale === activeLocale
        && old?.turnId === tail.turnId && old.turnNumber === tail.turnNumber;
      const files = tail?.files;
      const sameFiles = sameTurn && (files === old?.files || (files && old?.files && files.length === old.files.length
        && files.every((file, i) => file.path === old.files![i]!.path && file.description === old.files![i]!.description)));
      if (!sameFiles) {
        if (old?.files) actions.previousElementSibling!.remove();
        if (files) actions.before(renderPresentedFiles(doc, files, (path, name) => {
          if (session && session === controller.store.getSnapshot().activeSessionId) openPresentedFile({path, name});
        }));
      }
      if (sameTurn && old.tokens === tail.tokens && old.compare === tail.compare) {
        if (tail.compare && !actions.isConnected) updateTurnComparison(actions.querySelector(".rsi-turn-changes")!, state);
        if (old !== tail) previous.tail = tail;
        return;
      }
      if (old?.tokens) actions.querySelector('[data-action="turn-usage"]')!.remove();
      if (old?.compare) actions.querySelector(".rsi-turn-changes")!.remove();
      if (!tail) {
        tails.delete(actions);
        return;
      }
      const clock = actions.querySelector("time");
      if (tail.tokens) actions.insertBefore(statistics.turnButton(tail.tokens, tail.turnNumber), clock);
      if (tail.compare) {
        const button = messageAction("file-diff", t("review.turnFiles", {turn:tail.turnNumber}), () => {
          dock.selectRightTab({kind:"builtin", tab:"review"});
          rightAside.querySelector<HTMLButtonElement>('[data-action="close-inspector"]')?.focus();
          void controller.loadDiffReview({kind:"open", turn:tail.turnId});
        });
        button.classList.add("rsi-turn-changes");
        button.dataset.turnId = tail.turnId;
        button.append(doc.createElement("span"));
        updateTurnComparison(button, state);
        actions.insertBefore(button, clock);
      }
      tails.set(actions, {tail, session, locale:activeLocale});
    }

    let lastTurns: readonly AssembledTurn[] = [];

    const syncReasoningInPlace = (
      row: TranscriptRow,
      showReasoning: boolean,
      displayView: TranscriptViewMode,
      turnNumber: number,
    ) => {
      const article = row.el;
      if (turnNumber > 0) {
        if (article.dataset.turnNumber !== String(turnNumber)) {
          article.dataset.turnNumber = String(turnNumber);
        }
      } else if (article.dataset.turnNumber !== undefined) {
        delete article.dataset.turnNumber;
      }
      if (!row.entry.reasoning || !showReasoning) {
        if (row.detailsEl?.parentNode) row.detailsEl.remove();
      } else {
        const details = row.detailsEl ??= reasoningBlock(row.entry.reasoning);
        if (row.reasoningDisplayView === "verbose" || displayView === "verbose") {
          details.open = displayView === "verbose";
        }
        if (details.parentNode !== article) article.insertBefore(details, row.bodyEl!);
      }
      row.showReasoning = showReasoning;
      row.reasoningDisplayView = displayView;
    };

    const projectItems = (
      entries: ConversationEntry[],
      mode: "chat" | "trajectory",
    ): readonly FoldedChatItem[] => {
      if (mode === "trajectory") {
        lastTurns = [];
        return entries.map(entry => ({
          kind: "entry",
          key: entry.id,
          turnNumber: 0,
          entry,
          showReasoning: true,
        }));
      }
      if (!enableFolding) {
        lastTurns = [];
        return entries
          .filter(e => e.role !== "tool" && !(e.role === "assistant" && !e.text.trim() && !e.streaming))
          .map(entry => ({
            kind: "entry",
            key: entry.id,
            turnNumber: 0,
            entry,
            showReasoning: false,
          }));
      }
      lastTurns = assembleConversationTurns(entries);
      const detailed = rowOptions.ownHistory && controller.preferences.displayStore.getSnapshot().performance_usage === "detailed";
      return projectFoldedChatItems(lastTurns, currentFoldingPolicy(), manualDisclosures, lastRunning,
        detailed ? turn => controller.turnUsage(turn) : undefined,
        rowOptions.ownHistory ? turn => controller.canOfferAction(turn) : undefined);
    };

    const filterRow = (el: HTMLElement, entry: ConversationEntry, query?: RegExp) => {
      el.hidden = query !== undefined && !matchesTrajectory(entry, query);
      return el.hidden ? 0 : 1;
    };

    const renderTurnFoldEl = (
      item: Extract<FoldedChatItem, { kind: "turn-fold" | "tool-fold" }>,
      existing?: HTMLElement,
    ): HTMLElement => {
      const turn = item.kind === "turn-fold" ? item : undefined;
      const disclosureKey = turn?.turnKey ?? item.key;
      const summary = item.kind === "tool-fold"
        ? t(item.count === 1 ? "tool.oneSubcall" : "tool.subcalls", {count: item.count})
        : item.summaryText;
      const el = existing ?? doc.createElement("div");
      if (!existing) {
        el.className = turn ? "rsi-turn-fold" : "rsi-tool-fold";
        el.dataset.turnKey = disclosureKey;
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.className = "rsi-turn-fold-toggle";
        btn.dataset.action = turn ? "toggle-turn-fold" : "toggle-subcalls";
        btn.dataset.turnKey = disclosureKey;
        btn.addEventListener("click", () => {
          manualDisclosures.set(disclosureKey, btn.getAttribute("aria-expanded") !== "true");
          foldRevision += 1;
          renderTranscript(false, false, true);
        });
        el.append(btn);
      }
      const btn = el.firstElementChild!;
      const turnStr = String(item.turnNumber);
      if (el.dataset.turnNumber !== turnStr) el.dataset.turnNumber = turnStr;
      const expandedStr = String(item.expanded);
      if (btn.getAttribute("aria-expanded") !== expandedStr) btn.setAttribute("aria-expanded", expandedStr);
      btn.classList.toggle("is-error", Boolean(turn?.hasError));
      btn.classList.toggle("is-streaming", Boolean(turn?.isStreaming));
      if (btn.textContent !== summary) btn.textContent = summary;

      let preview = el.children[1];
      if (turn?.reasoningPreview && !item.expanded) {
        if (!preview) {
          preview = doc.createElement("p");
          preview.className = "rsi-turn-fold-preview";
          el.append(preview);
        }
        if (preview.textContent !== turn.reasoningPreview) preview.textContent = turn.reasoningPreview;
      } else {
        preview?.remove();
      }
      return el;
    };

    const virtualList = createVirtualList<FoldedChatItem, "chat" | "trajectory">({
      doc,
      scrollPort: transcript,
      host: root,
      getKey: item => item.key,
      estimateHeight: (item, mode) => {
        if (item.kind === "action-card") return 150;
        if (item.kind === "turn-tail") return item.tail.files ? 100 : 32;
        if (item.kind === "tool-fold") return 34;
        if (item.kind === "turn-fold") return item.reasoningPreview && !item.expanded ? 56 : 36;
        return mode === "trajectory"
          ? 37
          : item.entry.role === "user"
            ? 84
            : Math.min(480, 96 + Math.floor(item.entry.text.length / 4)) + (item.tail?.files ? 72 : 0);
      },
      getGap: mode => (mode === "chat" ? 16 : 0),
      threshold: 160,
      overscanPx: mode => (mode === "trajectory" ? 220 : 600),
      getFocusTarget: el =>
        el.querySelector<HTMLElement>(".rsi-record-toggle, .rsi-turn-fold-toggle, .rsi-tool-result > summary") ?? el,
      onUnmountItem: (_key, el) => {
        if (el.dataset.actionCard) actionCards.unmount(el);
        if (el.dataset.entryId) reconciledEntries.get(el.dataset.entryId)?.tool?.setMounted(false);
        if (reconciledEntries.size <= MAX_RETAINED_ROWS) return;
        for (const [k, r] of reconciledEntries) {
          if (!r.el.isConnected) {
            reconciledEntries.delete(k);
            if (reconciledEntries.size <= MAX_RETAINED_ROWS) break;
          }
        }
      },
      renderItem: (item, existingEl, mode) => {
        if (item.kind === "action-card") return actionCards.render(item.card, existingEl);
        if (item.kind === "turn-tail") {
          const row = existingEl ?? doc.createElement("div");
          if (!existingEl) {
            const actions = doc.createElement("div");
            actions.className = "rsi-entry-actions";
            row.append(actions);
          }
          renderTurnTail(row.lastElementChild as HTMLElement, item.tail);
          return row;
        }
        if (item.kind === "turn-fold" || item.kind === "tool-fold") {
          return renderTurnFoldEl(item, existingEl);
        }
        const entry = item.entry;
        const existing = reconciledEntries.get(entry.id);
        const row: TranscriptRow = existing ?? {el:doc.createElement("article"), entry};
        const el = row.el;
        if (existing) {
          reconciledEntries.delete(entry.id);
          reconciledEntries.set(entry.id, existing);
          const rowLocaleChanged = activeLocaleChanged || existing.renderedLocale !== activeLocale;
          const rowModeChanged = activeModeChanged || existing.renderedMode !== mode;
          const displayView = controller.preferences.displayStore.getSnapshot().transcript_view;
          const reasoningChanged = Boolean(entry.reasoning) && (
            existing.showReasoning !== item.showReasoning
            || (mode === "chat" && existing.reasoningDisplayView !== displayView)
          );
          const needsHydrate = mode === "chat" && !existing.hydrated;
          if (
            mode === "chat" &&
            existing.hydrated &&
            existing.entry === entry &&
            existing.displayText === item.displayText &&
            !rowLocaleChanged &&
            !rowModeChanged &&
            reasoningChanged
          ) {
            syncReasoningInPlace(existing, item.showReasoning, displayView, item.turnNumber);
          } else if (
            existing.entry !== entry ||
            existing.displayText !== item.displayText ||
            reasoningChanged ||
            rowLocaleChanged ||
            needsHydrate ||
            (rowModeChanged && (entry.reasoning || entry.streaming))
          ) {
            buildOrUpdateArticle(
              existing,
              entry,
              mode,
              rowLocaleChanged,
              needsHydrate,
              item.showReasoning,
              item.turnNumber,
              item.displayText,
            );
            existing.entry = entry;
          } else if (
            rowModeChanged &&
            mode === "trajectory" &&
            !el.firstElementChild?.classList.contains("rsi-record-toggle")
          ) {
            addRecordToggle(existing, entry);
          }
          existing.renderedMode = mode;
          existing.renderedLocale = activeLocale;
        } else {
          buildOrUpdateArticle(row, entry, mode, activeLocaleChanged, false, item.showReasoning, item.turnNumber, item.displayText);
          reconciledEntries.set(entry.id, row);
        }
        if (row.actions) renderTurnTail(row.actions, item.tail);
        if (entry.role === "tool") {
          el.classList.toggle("rsi-subcall", item.nested === true);
          row.tool?.setMounted(true);
        }
        filterRow(el, entry, activeQuery);
        return el;
      },
    });
    return {
      root,
      render(
        entries: ConversationEntry[],
        mode: "chat" | "trajectory",
        modeChanged: boolean,
        localeChanged: boolean,
        query?: RegExp,
        layoutOpts?: { anchorToEnd?: boolean; anchor?: VirtualListAnchor | null; resetMeasurements?: boolean },
      ) {
        const filterChanged = previousQuery !== query;
        const state = controller.store.getSnapshot();
        const running = !!rowOptions.ownHistory && state.activeSessionRunning
          && entries.at(-1)?.turnId !== state.lastTerminalTurn;
        const foldChanged = enableFolding && mode === "chat" && (previousFoldRev !== foldRevision || lastRunning !== running);
        lastRunning = running;
        previousQuery = query;
        if (layoutOpts?.resetMeasurements) {
          virtualList.clearMeasurements();
          clearRows();
        }
        activeLocale = localeStore.getSnapshot();
        if (previous === entries && !modeChanged && !localeChanged && !foldChanged) {
          if (filterChanged) {
            activeLocaleChanged = false;
            activeModeChanged = false;
            activeQuery = query;
            if (virtualList.isVirtualized() || (query === undefined && entries.length > 160)) {
              const items = projectItems(entries, mode);
              virtualList.update(items, mode, {
                disableVirtualization: query !== undefined,
                anchorToEnd: layoutOpts?.anchorToEnd,
                anchor: layoutOpts?.anchor,
              });
              visible = query
                ? items.reduce((acc, item) => acc + (item.kind === "entry" && matchesTrajectory(item.entry, query) ? 1 : 0), 0)
                : items.length;
            } else {
              visible = 0;
              for (const { el, entry } of reconciledEntries.values()) visible += filterRow(el, entry, query);
            }
          }
          return visible;
        }
        previous = entries;
        previousFoldRev = foldRevision;
        activeLocaleChanged = localeChanged;
        activeModeChanged = modeChanged;
        activeQuery = query;
        const items = projectItems(entries, mode);
        virtualList.update(items, mode, {
          disableVirtualization: query !== undefined,
          forceReRender: modeChanged || localeChanged || foldChanged,
          anchorToEnd: layoutOpts?.anchorToEnd,
          anchor: layoutOpts?.anchor,
        });
        if (!query) {
          visible = items.length;
        } else {
          visible = 0;
          for (const item of items) {
            if (item.kind === "entry" && matchesTrajectory(item.entry, query)) visible++;
          }
        }
        return visible;
      },
      getTurns: () => lastTurns,
      captureAnchor: () => virtualList.captureAnchor(),
      isVirtualized: () => virtualList.isVirtualized(),
      isPinnedToEnd: () => virtualList.isPinnedToEnd(),
      dispose: () => {
        clearRows();
        virtualList.dispose();
      },
    };
  };
  const durableRows = makeTranscriptRows({ enableFolding: true, ownHistory: true });
  const liveRows = makeTranscriptRows({ enableFolding: false });
  transcript.append(durableRows.root, liveRows.root);

  function mountInheritedHistory() {
    const rows = makeTranscriptRows({enableFolding:true});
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
    trajectoryTools.hidden = !state.activeSessionId || state.viewMode !== "trajectory";
    if (trajectoryTools.hidden && trajectoryFilter.value) {
      trajectoryFilter.value = "";
      trajectoryQuery = undefined;
    }
    if (transferFocus) transcript.focus({preventScroll:true});
  };

  const renderTranscript = (prepended = false, controlsChanged = false, foldOnly = false) => {
    const state = controller.store.getSnapshot();
    const locale = localeStore.getSnapshot();
    const sessionChanged = previousTranscriptSessionId !== state.activeSessionId;
    if (sessionChanged) {
      previousTranscriptSessionId = state.activeSessionId;
      pendingSessionOpenAnchor = true;
    }
    const modeChanged = previousTranscriptMode !== state.viewMode;
    const localeChanged = previousTranscriptLocale !== locale;
    const nearBottom =
      !prepended &&
      (durableRows.isVirtualized()
        ? (foldOnly
            ? durableRows.isPinnedToEnd()
            : durableRows.isPinnedToEnd() || transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight <= 160)
        : transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight <= 160);
    const anchorToEnd = !prepended && !trajectoryQuery && (pendingSessionOpenAnchor || nearBottom);
    const virtualAnchor =
      !anchorToEnd && (prepended || (modeChanged && durableRows.isVirtualized()))
        ? durableRows.captureAnchor()
        : null;
    const anchor = prepended && !durableRows.isVirtualized()
      ? transcript.querySelector<HTMLElement>("[data-entry-id]")
      : null;
    const anchorTop = anchor?.getBoundingClientRect().top;
    const previousHeight = prepended && !durableRows.isVirtualized() ? transcript.scrollHeight : 0;
    const targetLabelledBy = state.viewMode === "trajectory" ? "rsi-tab-trajectory" : "rsi-tab-chat";
    if (transcript.getAttribute("aria-labelledby") !== targetLabelledBy) {
      transcript.setAttribute("aria-labelledby", targetLabelledBy);
    }
    if (controlsChanged) syncHistoryControls(state);
    if (localeChanged) {
      earlierHistory.textContent = t("history.earlier");
      trajectoryFilter.placeholder = t("trajectory.filter");
      trajectoryFilter.setAttribute("aria-label", trajectoryFilter.placeholder);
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
        {resetMeasurements:sessionChanged},
      );
      if (mounted.divider.hidden !== (inherited === 0)) mounted.divider.hidden = inherited === 0;
    } else if (inheritedHistory) {
      inheritedHistory.rows.dispose();
      inheritedHistory.rows.root.remove();
      inheritedHistory.divider.remove();
      inheritedHistory = undefined;
    }
    const durable = durableRows.render(
      state.entries,
      state.viewMode,
      modeChanged,
      localeChanged,
      trajectoryQuery,
      { anchorToEnd, anchor: virtualAnchor, resetMeasurements: sessionChanged },
    );
    const live = foldOnly
      ? state.liveEntries.length
      : liveRows.render(
          state.liveEntries,
          state.viewMode,
          modeChanged,
          localeChanged,
          trajectoryQuery,
          { resetMeasurements: sessionChanged },
        );
    const matches = inherited + durable + live;
    if (matches > 0) pendingSessionOpenAnchor = false;
    const status = trajectoryQuery && !matches ? t("trajectory.noMatches") : "";
    if (filterStatus.textContent !== status) filterStatus.textContent = status;
    const empty = !trajectoryQuery && !matches && state.earlierHistoryBefore === null && (!state.activeSessionId || state.historyLoaded);
    mainArea.classList.toggle("rsi-new-conversation", !state.activeSessionId && empty);
    if (empty) {
      headingText.textContent = t("empty.heading");
      previewLabel.textContent = t("empty.preview");
      heroMark.element.hidden = previewLabel.hidden = Boolean(state.activeSessionId);
      const activeWs = state.workspaces.find(ws => ws.id === state.activeWorkspaceId);
      emptyWorkspace.textContent = activeWs ? displayWorkspaceName(activeWs) : state.activeWorkspace;
      emptyWorkspace.title = state.activeWorkspace;
      chooseWorkspace.textContent = t("workspace.choose");
      emptyWorkspace.hidden = !state.activeSessionId;
      chooseWorkspace.hidden = Boolean(state.activeSessionId || state.workspaces.length);
      workspaceChip.hidden = Boolean(state.activeSessionId || !state.workspaces.length);
      if (!workspaceChip.hidden) {
        blankWorkspace.value = state.activeWorkspaceId ?? "";
        blankWorkspace.title = state.activeWorkspace;
      }
      if (!emptyPlaceholderEl.parentElement) transcript.append(emptyPlaceholderEl);
    } else {
      emptyPlaceholderEl.remove();
      if (prepended && !durableRows.isVirtualized()) {
        transcript.scrollTop += anchor?.isConnected && anchorTop !== undefined
          ? anchor.getBoundingClientRect().top - anchorTop : transcript.scrollHeight - previousHeight;
      } else if (anchorToEnd && !durableRows.isVirtualized()) {
        transcript.scrollTop = transcript.scrollHeight;
      }
    }
    heroMark.show(empty && !state.activeSessionId && !mainArea.hidden);
    const turns = durableRows.getTurns();
    if (lastDurableTurns !== turns) {
      lastDurableTurns = turns;
      turnOutline.update(turns, getStageWidth(), Boolean(state.activeSessionId) && state.viewMode === "chat");
    }
  };
  trajectoryFilter.addEventListener("input", () => {
    const text = trajectoryFilter.value.trim();
    trajectoryQuery = text ? new RegExp(text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "iu") : undefined;
    renderTranscript();
    transcript.scrollTop = 0;
  });

  const renderInteractions = createInteractionCards(interactionZone, controller);

  let fileOnMount: WorkspaceFileSelection | undefined;
  function openPresentedFile(file: WorkspaceFileSelection) {
    if (readPane?.openFile) {
      void readPane.openFile(file);
      return;
    }
    fileOnMount = file;
    try { dock.selectRightTab({kind: "builtin", tab: "files"}); }
    finally { fileOnMount = undefined; }
  }

  let readPane: {
    tab: "files" | "tasks" | "terminal"; sessionId: string | null; locale: LocaleCode;
    openFile?: (file: WorkspaceFileSelection) => Promise<void>;
    syncFiles?: () => void;
    dispose: () => void; sync?: () => void; fit?: () => { cols: number; rows: number }; focusFiles?: () => void;
  } | undefined;
  let syncSecondaryFiles: (() => void) | undefined;
  function closeAndForgetBrowserTab(id: string) {
    const entry = mountedBrowsers.get(id);
    if (entry) {
      entry.handle.dispose();
      mountedBrowsers.delete(id);
    }
    browserCheckpoints.delete(id);
    persistBrowserCheckpoints();
    dock.closeBrowserTab(id);
  }

  function buildDockHeader(
    dockState: ReturnType<typeof dock.store.getSnapshot>,
    titleText: string,
    rawTitle: string,
  ) {
    const header = doc.createElement("div");
    header.className = "rsi-dock-header";

    const strip = doc.createElement("div");
    strip.className = "rsi-dock-tablist";
    strip.setAttribute("role", "tablist");
    strip.setAttribute("aria-label", t("dock.tabs"));
    strip.dataset.dockTablist = "true";

    const addTabButton = (
      tab: RightDockTab,
      label: string,
      fullTitle: string,
      closableBrowserId?: string,
    ) => {
      const wrap = doc.createElement("div");
      wrap.className = "rsi-dock-tab-item";
      const isSelected = rightDockTabEquals(dockState.rightTab, tab);
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.setAttribute("role", "tab");
      btn.setAttribute("aria-selected", String(isSelected));
      btn.dataset.dockStripTab = rightDockTabDatasetValue(tab);
      btn.className = isSelected ? "rsi-dock-tab is-active" : "rsi-dock-tab";
      btn.title = fullTitle;
      btn.textContent = truncateDockTabTitle(label, 24);
      btn.addEventListener("click", () => {
        dock.selectRightTab(tab);
        if (tab.kind === "builtin" && tab.tab === "review") void controller.loadDiffReview();
        else if (tab.kind === "builtin" && tab.tab === "terminal") {
          const fitted = readPane?.tab === "terminal" ? readPane.fit?.() : undefined;
          void controller.openTerminal(fitted?.cols, fitted?.rows);
        }
      });
      if (closableBrowserId) {
        btn.addEventListener("auxclick", ev => {
          if (ev.button !== 1) return;
          ev.preventDefault();
          closeAndForgetBrowserTab(closableBrowserId);
        });
      }
      wrap.append(btn);
      if (closableBrowserId) {
        const x = doc.createElement("button");
        x.type = "button";
        x.className = "rsi-dock-tab-close";
        x.dataset.closeBrowserTab = closableBrowserId;
        x.setAttribute("aria-label", `${t("dock.closeTab")}: ${fullTitle}`);
        x.textContent = "×";
        x.addEventListener("click", ev => {
          ev.stopPropagation();
          closeAndForgetBrowserTab(closableBrowserId);
        });
        wrap.append(x);
      }
      strip.append(wrap);
    };

    for (const builtin of BUILTIN_RIGHT_DOCK_TABS) {
      const label = t(`dock.${builtin}`);
      addTabButton({ kind: "builtin", tab: builtin }, label, label);
    }
    if (browserFeatureEnabled) {
      for (const bt of dockState.browserTabs) {
        addTabButton({ kind: "browser", id: bt.id }, bt.title, bt.title, bt.id);
      }
      const addBrowser = doc.createElement("button");
      addBrowser.type = "button";
      addBrowser.className = "rsi-btn-ghost rsi-dock-add-browser";
      addBrowser.dataset.dockAction = "new-browser";
      addBrowser.title = t("dock.newBrowser");
      addBrowser.setAttribute("aria-label", t("dock.newBrowser"));
      addBrowser.textContent = "+";
      addBrowser.addEventListener("click", () => {
        const id = dock.openBrowserTab();
        mountedBrowsers.get(id)?.handle.focusAddress();
      });
      strip.append(addBrowser);
    }
    for (const [key, item] of pluginTabs) {
      const raw = (item.title ?? item.id).trim() || item.id;
      addTabButton({ kind: "plugin", key }, raw, raw);
    }

    const title = doc.createElement("strong");
    title.textContent = truncateDockTabTitle(titleText, 24);
    title.title = rawTitle;

    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.dataset.action = "close-inspector";
    closeBtn.className = "rsi-btn-ghost";
    closeBtn.textContent = "✕";
    closeBtn.setAttribute("aria-label", t("settings.close"));
    closeBtn.addEventListener("click", () => toggleInspector());

    header.append(title, closeBtn);

    const actions = doc.createElement("div");
    actions.className = "rsi-dock-actions";

    const splitBtn = doc.createElement("button");
    splitBtn.type = "button";
    splitBtn.className = dockState.secondaryTab ? "rsi-btn is-active" : "rsi-btn-ghost";
    splitBtn.dataset.dockAction = "split";
    splitBtn.title = t("dock.split");
    splitBtn.setAttribute("aria-label", t("dock.split"));
    splitBtn.setAttribute("aria-pressed", String(Boolean(dockState.secondaryTab)));
    splitBtn.textContent = "◫";
    splitBtn.addEventListener("click", () => {
      dock.toggleSplit(
        undefined,
        rightAside.clientWidth || (typeof window !== "undefined" ? window.innerWidth : 1440),
      );
    });

    const floatBtn = doc.createElement("button");
    floatBtn.type = "button";
    floatBtn.className = dockState.floatMode ? "rsi-btn is-active" : "rsi-btn-ghost";
    floatBtn.dataset.dockAction = "float";
    floatBtn.title = t("dock.float");
    floatBtn.setAttribute("aria-label", t("dock.float"));
    floatBtn.setAttribute("aria-pressed", String(dockState.floatMode));
    floatBtn.textContent = "❐";
    floatBtn.addEventListener("click", () => {
      dock.toggleFloat(
        typeof window !== "undefined" ? window.innerWidth : 1440,
        typeof window !== "undefined" ? window.innerHeight : 900,
      );
    });

    const fsBtn = doc.createElement("button");
    fsBtn.type = "button";
    fsBtn.className = dockState.fullscreen ? "rsi-btn is-active" : "rsi-btn-ghost";
    fsBtn.dataset.dockAction = "fullscreen";
    fsBtn.title = t("dock.fullscreen");
    fsBtn.setAttribute("aria-label", t("dock.fullscreen"));
    fsBtn.setAttribute("aria-pressed", String(dockState.fullscreen));
    fsBtn.textContent = "⛶";
    fsBtn.addEventListener("click", () => dock.toggleFullscreen());

    actions.append(splitBtn, floatBtn, fsBtn);

    const dockBar = doc.createElement("div");
    dockBar.className = "rsi-dock-bar";
    dockBar.append(strip, actions);

    header.addEventListener("pointerdown", event => {
      if (!dock.store.getSnapshot().floatMode) return;
      if (event.target instanceof Element && event.target.closest("button, input, select")) return;
      const startX = event.clientX;
      const startY = event.clientY;
      const startRect = dock.store.getSnapshot().floatRect;
      const onMove = (move: PointerEvent) => {
        dock.setFloatRect(
          {
            ...startRect,
            x: startRect.x + (move.clientX - startX),
            y: startRect.y + (move.clientY - startY),
          },
          typeof window !== "undefined" ? window.innerWidth : 1440,
          typeof window !== "undefined" ? window.innerHeight : 900,
        );
      };
      const onUp = () => {
        doc.removeEventListener("pointermove", onMove);
        doc.removeEventListener("pointerup", onUp);
      };
      doc.addEventListener("pointermove", onMove);
      doc.addEventListener("pointerup", onUp);
    });

    return { header, dockBar, title, closeBtn };
  }

  let secondaryDispose: (() => void) | undefined;
  let lastRightDockStructure = "";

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
      let totals = button.querySelector(".rsi-turn-totals");
      if (!totals) {
        totals = doc.createElement("span");
        totals.className = "rsi-turn-totals";
        totals.append(doc.createElement("span"), doc.createElement("span"));
        summary.after(totals);
      }
      totals.firstElementChild!.textContent = `+${page.added_lines}`;
      totals.lastElementChild!.textContent = `−${page.removed_lines}`;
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
    if (selected) button.setAttribute("aria-description", description || label);
    else button.removeAttribute("aria-description");
  }

  function renderReviewResult(content: HTMLElement, state: WorkbenchModelState) {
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
      renderReviewLines(content, state.reviewHunks, state.reviewFile ?? undefined);
    }
  }

  function renderSecondaryPane(
    container: HTMLElement,
    tab: RightDockTab,
    state: WorkbenchModelState,
  ) {
    if (tab.kind === "builtin" && tab.tab === "review") {
      renderReviewResult(container, state);
      return;
    }
    if (tab.kind === "builtin" && tab.tab === "tasks") {
      secondaryDispose = mountTasks(container, controller.mux, observationsFor(state.activeSessionId), childChat.open);
      return;
    }
    if (tab.kind === "builtin" && tab.tab === "files" && state.activeSessionId) {
      const dummyClose = doc.createElement("button");
      const filesPane = mountWorkspaceFiles(
        container,
        dummyClose,
        controller,
        observationsFor(state.activeSessionId)!,
        fileTransfers,
        localLauncher,
      );
      syncSecondaryFiles = filesPane.syncFiles;
      secondaryDispose = () => {
        syncSecondaryFiles = undefined;
        filesPane.dispose();
      };
      return;
    }
    const label = doc.createElement("p");
    label.textContent = tab.kind === "builtin" ? t(`dock.${tab.tab}`) : t("dock.browser");
    container.append(label);
  }

  const renderRightDock = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();
    const rightVisible = panelArea.hidden && dockState.rightOpen;
    rightAside.hidden = !rightVisible;
    rightAside.classList.toggle("is-floating", dockState.rightOpen && dockState.floatMode);
    rightAside.classList.toggle("is-fullscreen", dockState.rightOpen && dockState.fullscreen);
    if (dockState.rightOpen && dockState.floatMode) {
      rightAside.style.left = `${dockState.floatRect.x}px`;
      rightAside.style.top = `${dockState.floatRect.y}px`;
      rightAside.style.width = `${dockState.floatRect.width}px`;
      rightAside.style.height = `${dockState.floatRect.height}px`;
    } else {
      rightAside.style.left = "";
      rightAside.style.top = "";
      rightAside.style.width = "";
      rightAside.style.height = "";
    }
    inspectorSize.divider.hidden = rightAside.hidden || dockState.floatMode || dockState.fullscreen;
    inspectorSize.divider.setAttribute("aria-label", t("dock.resize"));
    renderDrawerScrim();

    const structureKey = [
      rightVisible ? "1" : "0",
      rightDockTabDatasetValue(dockState.rightTab),
      dockState.secondaryTab ? rightDockTabDatasetValue(dockState.secondaryTab) : "",
      dockState.splitRatio.toFixed(3),
      dockState.floatMode ? "f" : "",
      dockState.fullscreen ? "F" : "",
      dockState.browserTabs.map(b => `${b.id}:${b.title}`).join(","),
      browserFeatureEnabled ? "b1" : "b0",
      state.activeSessionId ?? "",
      localeStore.getSnapshot(),
    ].join("|");

    if (readPane) {
      if (
        rightVisible &&
        dockState.rightTab.kind === "builtin" &&
        dockState.rightTab.tab === readPane.tab &&
        readPane.sessionId === state.activeSessionId &&
        readPane.locale === localeStore.getSnapshot() &&
        structureKey === lastRightDockStructure
      ) {
        return;
      }
      readPane.dispose();
      readPane = undefined;
    }
    if (secondaryDispose) {
      secondaryDispose();
      secondaryDispose = undefined;
    }
    lastRightDockStructure = structureKey;
    if (!rightVisible) {
      unmountRightPlugin();
      rightAside.replaceChildren();
      return;
    }

    if (dockState.rightTab.kind === "browser") {
      unmountRightPlugin();
      const tabId = dockState.rightTab.id;
      const meta = dockState.browserTabs.find(b => b.id === tabId);
      const rawTitle = meta?.title ?? t("dock.browser");
      const { header, dockBar } = buildDockHeader(dockState, rawTitle, rawTitle);
      const content = doc.createElement("div");
      content.className = "rsi-dock-body rsi-dock-body-browser";

      let mounted = mountedBrowsers.get(tabId);
      if (!mounted) {
        const host = doc.createElement("div");
        host.className = "rsi-browser-host";
        const handle = mountSidebarBrowserPane({
          container: host,
          tabId,
          initialUrl: meta?.initialUrl,
          restoreCheckpoint: browserCheckpoints.get(tabId),
          applicationOrigin: browserOrigin,
          onTitleChange: nextTitle => dock.updateBrowserTabTitle(tabId, nextTitle),
          onCheckpointChange: cp => {
            if (cp) browserCheckpoints.set(tabId, cp);
            else browserCheckpoints.delete(tabId);
            persistBrowserCheckpoints();
          },
        });
        mounted = { host, handle };
        mountedBrowsers.set(tabId, mounted);
      }
      content.append(mounted.host);
      rightAside.replaceChildren(header, dockBar, content);
      return;
    }

    if (dockState.rightTab.kind === "plugin") {
      const pluginKey = dockState.rightTab.key;
      const activePluginContribution = pluginTabs.get(pluginKey);
      const rawTitle = (
        activePluginContribution?.title ??
        activePluginContribution?.id ??
        pluginKey
      ).trim();
      const genId =
        activePluginContribution?.pluginGenerationId ??
        activePluginContribution?.pluginId ??
        "";

      if (
        mountedRightPlugin &&
        activePluginContribution &&
        mountedRightPlugin.key === pluginKey &&
        mountedRightPlugin.pluginId === activePluginContribution.pluginId &&
        mountedRightPlugin.contributionId === activePluginContribution.id &&
        mountedRightPlugin.generationId === genId &&
        mountedRightPlugin.renderFn === activePluginContribution.render &&
        (activePluginContribution.pluginId === "workspace-plugin" ||
          mountedRightPlugin.sessionId === slots.activeSessionId) &&
        mountedRightPlugin.contentEl.parentElement === rightAside &&
        mountedRightPlugin.containerEl.parentElement === mountedRightPlugin.contentEl
      ) {
        mountedRightPlugin.headerTitleEl.textContent = truncateDockTabTitle(rawTitle, 24);
        mountedRightPlugin.headerTitleEl.title = rawTitle;
        mountedRightPlugin.headerCloseBtn.setAttribute("aria-label", t("settings.close"));
        return;
      }

      unmountRightPlugin();
      rightAside.replaceChildren();

      const { header, dockBar, title, closeBtn } = buildDockHeader(dockState, rawTitle, rawTitle);

      const content = doc.createElement("div");
      content.className = "rsi-dock-body";
      content.dataset.slot = "sidebar.right.tab";
      content.dataset.pluginTabKey = pluginKey;

      if (activePluginContribution) {
        const isolatedContainer = doc.createElement("div");
        isolatedContainer.className = "rsi-plugin-dock-container";
        isolatedContainer.dataset.pluginId = activePluginContribution.pluginId;
        isolatedContainer.dataset.contributionId = activePluginContribution.id;
        content.appendChild(isolatedContainer);
        const disposeMount = slots.mountContribution(
          activePluginContribution,
          isolatedContainer,
          `right-tab:${activePluginContribution.pluginId}:${activePluginContribution.id}`,
        );
        mountedRightPlugin = {
          key: pluginKey,
          pluginId: activePluginContribution.pluginId,
          contributionId: activePluginContribution.id,
          generationId: genId,
          renderFn: activePluginContribution.render,
          sessionId: slots.activeSessionId,
          headerTitleEl: title,
          headerCloseBtn: closeBtn,
          contentEl: content,
          containerEl: isolatedContainer,
          dispose: disposeMount,
        };
      }
      rightAside.append(header, dockBar, content);
      return;
    }

    unmountRightPlugin();
    const focusedReview = rightAside.contains(doc.activeElement)
      ? (doc.activeElement as HTMLElement | null)?.dataset.reviewControl : undefined;
    rightAside.replaceChildren();

    const activeTitle = t(`dock.${dockState.rightTab.tab}`);
    const { header, dockBar, closeBtn } = buildDockHeader(dockState, activeTitle, activeTitle);

    const content = doc.createElement("div");
    content.className = "rsi-dock-body";

    const activeBuiltinTab = dockState.rightTab.tab;
    if (activeBuiltinTab === "files") {
      const { activeSessionId: sessionId } = state;
      if (sessionId) {
        readPane = {
          tab: "files", sessionId, locale: localeStore.getSnapshot(),
          ...mountWorkspaceFiles(
            content,
            closeBtn,
            controller,
            observationsFor(sessionId)!,
            fileTransfers,
            localLauncher,
            fileOnMount,
          ),
        };
      } else {
        content.textContent = t("files.session");
      }
    } else if (activeBuiltinTab === "review") {
      closeBtn.dataset.reviewControl = "close";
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
        content.append(controls);
      }

      renderReviewResult(content, state);
    } else if (activeBuiltinTab === "terminal") {
      const pane = mountTerminalPane(content, controller);
      readPane = {
        tab: "terminal",
        sessionId: state.activeSessionId,
        locale: localeStore.getSnapshot(),
        sync: pane.sync,
        fit: pane.fit,
        dispose: pane.dispose,
      };
    } else {
      const { activeSessionId: sessionId } = state;
      readPane = {
        tab: "tasks", sessionId, locale: localeStore.getSnapshot(),
        dispose: mountTasks(content, controller.mux, observationsFor(sessionId), childChat.open),
      };
    }

    if (dockState.secondaryTab) {
      const splitWrap = doc.createElement("div");
      splitWrap.className = "rsi-dock-split";
      content.style.flex = `0 0 ${Math.round(dockState.splitRatio * 100)}%`;
      const divider = doc.createElement("div");
      divider.className = "rsi-dock-split-divider";
      divider.setAttribute("role", "separator");
      divider.setAttribute("aria-orientation", "vertical");
      divider.addEventListener("pointerdown", () => {
        const rect = splitWrap.getBoundingClientRect();
        if (rect.width <= 0) return;
        const onMove = (move: PointerEvent) => {
          dock.setSplitRatio((move.clientX - rect.left) / rect.width);
        };
        const onUp = () => {
          doc.removeEventListener("pointermove", onMove);
          doc.removeEventListener("pointerup", onUp);
        };
        doc.addEventListener("pointermove", onMove);
        doc.addEventListener("pointerup", onUp);
      });
      const secondary = doc.createElement("div");
      secondary.className = "rsi-dock-body rsi-dock-secondary";
      renderSecondaryPane(secondary, dockState.secondaryTab, state);
      splitWrap.append(content, divider, secondary);
      rightAside.append(header, dockBar, splitWrap);
    } else {
      rightAside.append(header, dockBar, content);
    }
    if (focusedReview && activeBuiltinTab === "review") {
      const control = focusedReview === "close" ? closeBtn :
        content.querySelector<HTMLElement>(`[data-review-control="${CSS.escape(focusedReview)}"]`)
        ?? content.querySelector<HTMLElement>('[data-review-control="loading"]')
        ?? content.querySelector<HTMLElement>("[data-review-control]") ?? closeBtn;
      control.focus({preventScroll:true});
    }
  };

  let observedModel = controller.store.getSnapshot();
  let prevSetup = controller.setup.store.getSnapshot();
  let prevDock = dock.store.getSnapshot();

  let unsubMedia = controller.store.getSnapshot().draft.media.subscribe(renderAttachments);
  let unsubReferences = controller.store.getSnapshot().draft.references.subscribe(() => {
    suggestions.syncTokens();
    updateSendButton();
  });
  const unsubModel = controller.store.subscribe(() => {
    const prevModel = observedModel;
    const next = controller.store.getSnapshot();
    // Actions such as opening Review can publish a new state synchronously.
    observedModel = next;
    if (next.activeSessionId !== prevModel.activeSessionId) {
      fileTransfers.onSessionChange(next.activeSessionId);
    }
    if (next.draft !== prevModel.draft) {
      unsubMedia();
      unsubReferences();
      unsubMedia = next.draft.media.subscribe(renderAttachments);
      unsubReferences = next.draft.references.subscribe(() => {
        suggestions.syncTokens();
        updateSendButton();
      });
      suggestions.clearCommandClaim();
      quotePreview.clearQuotes();
      setDraft(next.draft.text);
      renderAttachments();
    }
    const sessionChanged = next.activeSessionId !== prevModel.activeSessionId;
    if (sessionChanged || next.draft !== prevModel.draft) preset.sync();
    if (sessionChanged || next.workspaces !== prevModel.workspaces) renderBlankWorkspaceOptions();
    if (sessionChanged) {
      actionCards.reset();
      suggestions.close();
      suggestions.clearCommandClaim();
      quotePreview.clearQuotes();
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
      if (modelScope === "turn") {
        modelScope = "session";
      }
      childChat.close();
      slots.setActiveSession(next.activeSessionId);
      showComposerSlots(slots.activeSessionId);
    }
    if (next.connected !== prevModel.connected) showConnection(next.connected);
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
        sessionOpenInApp.refresh();
      }
      if (next.viewMode !== prevModel.viewMode) selectViewTab();
    }
    if (next.activeSessionRunning !== prevModel.activeSessionRunning) renderSubmission();
    if (next.activeSessionId && next.lastTerminalTurn && (sessionChanged || next.lastTerminalTurn !== prevModel.lastTerminalTurn)) {
      void refreshActiveTelemetry(next.activeSessionId);
      if (!sessionChanged && sessionPanel.isOpen()) {
        void refreshPanelDetails();
        sessionPanel.refreshTools();
      }
    }
    if (sessionChanged || next.sessionModelSelection !== prevModel.sessionModelSelection ||
        next.sessionModelUnavailableReason !== prevModel.sessionModelUnavailableReason ||
        next.turnModelOverride !== prevModel.turnModelOverride) {
      if (!next.turnModelOverride && prevModel.turnModelOverride && modelScope === "turn") modelScope = "session";
      renderModelOptions();
    }
    if (next.lastError !== prevModel.lastError) {
      renderErrorBanner();
    }
    const historyControlsChanged = sessionChanged || next.viewMode !== prevModel.viewMode ||
      next.loadingEarlierHistory !== prevModel.loadingEarlierHistory || next.earlierHistoryBefore !== prevModel.earlierHistoryBefore;
    if (
      historyControlsChanged || next.entries !== prevModel.entries || next.inheritedEntries !== prevModel.inheritedEntries ||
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
    }
    if (
      sessionChanged ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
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
    if (next.approvals !== prevModel.approvals || next.questions !== prevModel.questions) {
      renderInteractions();
    }
    const {rightOpen, rightTab, secondaryTab} = dock.store.getSnapshot();
    const splitReview = rightOpen && secondaryTab?.kind === "builtin" && secondaryTab.tab === "review";
    const tab = rightOpen && rightTab.kind === "builtin" ? rightTab.tab : null;
    if (next.historyLoaded && (sessionChanged || !prevModel.historyLoaded)) {
      if (tab === "review" || splitReview) void controller.loadDiffReview();
    }
    if (!sessionChanged && (next.connected !== prevModel.connected ||
        (next.historyLoaded && !prevModel.historyLoaded))) {
      readPane?.syncFiles?.();
      syncSecondaryFiles?.();
    }
    const reviewChanged = next.reviewStatus !== prevModel.reviewStatus || next.reviewFiles !== prevModel.reviewFiles ||
      next.reviewFile !== prevModel.reviewFile || next.reviewHunks !== prevModel.reviewHunks;
    if (next.reviewPage !== prevModel.reviewPage || next.reviewStatus !== prevModel.reviewStatus || next.reviewTurn !== prevModel.reviewTurn) {
      const before = prevModel.reviewTurn ?? prevModel.reviewPage?.turn;
      const after = next.reviewTurn ?? next.reviewPage?.turn;
      for (const button of transcript.querySelectorAll<HTMLElement>(".rsi-turn-changes")) {
        if (button.dataset.turnId === before || button.dataset.turnId === after) updateTurnComparison(button, next);
      }
    }
    if (sessionChanged ||
        (tab === "review" && reviewChanged)) {
      renderRightDock();
    } else if (splitReview && reviewChanged) {
      const secondary = rightAside.querySelector<HTMLElement>(".rsi-dock-secondary");
      if (secondary) { secondary.replaceChildren(); renderReviewResult(secondary, next); }
    }
    if (tab === "terminal") {
      if (
        next.terminalOpen !== prevModel.terminalOpen ||
        next.terminalOutput !== prevModel.terminalOutput ||
        next.terminalCatalog !== prevModel.terminalCatalog ||
        next.terminalTabs !== prevModel.terminalTabs ||
        next.activeTerminalKey !== prevModel.activeTerminalKey
      ) {
        readPane?.sync?.();
      }
    }
    if (
      sessionChanged ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.activeWorkspace !== prevModel.activeWorkspace ||
      next.activeSessionRunning !== prevModel.activeSessionRunning ||
      next.activeSummary !== prevModel.activeSummary ||
      next.workspaces !== prevModel.workspaces ||
      next.mountedWorkspacePlugins !== prevModel.mountedWorkspacePlugins ||
      next.viewMode !== prevModel.viewMode
    ) {
      syncStagePanels();
    }
  });

  const unsubSetup = controller.setup.store.subscribe(() => {
    const nextSetup = controller.setup.store.getSnapshot();
    if (nextSetup.allowed !== prevSetup.allowed) {
      syncPresetSettings();
      preset.sync();
      sessionSurfacesView.sync();
    }
    if (
      nextSetup.allowed !== prevSetup.allowed ||
      nextSetup.configuredModels !== prevSetup.configuredModels ||
      nextSetup.latestDescription !== prevSetup.latestDescription ||
      nextSetup.defaultModel !== prevSetup.defaultModel ||
      nextSetup.defaultReasoningEffort !== prevSetup.defaultReasoningEffort
    ) {
      renderModelOptions();
    }
    settingsDialog.rerender("models");
    prevSetup = nextSetup;
  });

  const unsubDock = dock.store.subscribe(() => {
    const next = dock.store.getSnapshot();
    if (next.rightOpen !== prevDock.rightOpen || next.leftOpen !== prevDock.leftOpen ||
        next.isCompactViewport !== prevDock.isCompactViewport) syncInspectorWidth();
    if (
      next.leftOpen !== prevDock.leftOpen ||
      next.isCompactViewport !== prevDock.isCompactViewport ||
      next.isNarrowViewport !== prevDock.isNarrowViewport
    ) {
      renderLeftSidebar();
    }
    const secondaryChanged =
      (next.secondaryTab === null) !== (prevDock.secondaryTab === null) ||
      (next.secondaryTab !== null &&
        prevDock.secondaryTab !== null &&
        !rightDockTabEquals(next.secondaryTab, prevDock.secondaryTab));
    const rightChanged =
      next.rightOpen !== prevDock.rightOpen ||
      !rightDockTabEquals(next.rightTab, prevDock.rightTab) ||
      secondaryChanged ||
      next.splitRatio !== prevDock.splitRatio ||
      next.browserTabs !== prevDock.browserTabs;
    const chromeModeChanged =
      next.floatMode !== prevDock.floatMode ||
      next.fullscreen !== prevDock.fullscreen ||
      next.floatRect !== prevDock.floatRect;
    if (rightChanged || next.isCompactViewport !== prevDock.isCompactViewport) renderTopbar();
    if (rightChanged) {
      renderRightDock();
      if (secondaryChanged && next.secondaryTab?.kind === "builtin" && next.secondaryTab.tab === "review") {
        void controller.loadDiffReview();
      }
    } else if (chromeModeChanged && next.rightOpen) {
      rightAside.classList.toggle("is-floating", next.floatMode);
      rightAside.classList.toggle("is-fullscreen", next.fullscreen);
      if (next.floatMode) {
        rightAside.style.left = `${next.floatRect.x}px`;
        rightAside.style.top = `${next.floatRect.y}px`;
        rightAside.style.width = `${next.floatRect.width}px`;
        rightAside.style.height = `${next.floatRect.height}px`;
      } else {
        rightAside.style.left = "";
        rightAside.style.top = "";
        rightAside.style.width = "";
        rightAside.style.height = "";
      }
      inspectorSize.divider.hidden = next.floatMode || next.fullscreen;
      const floatBtn = rightAside.querySelector<HTMLButtonElement>('[data-dock-action="float"]');
      if (floatBtn) {
        floatBtn.setAttribute("aria-pressed", String(next.floatMode));
        floatBtn.className = next.floatMode ? "rsi-btn is-active" : "rsi-btn-ghost";
      }
      const fsBtn = rightAside.querySelector<HTMLButtonElement>('[data-dock-action="fullscreen"]');
      if (fsBtn) {
        fsBtn.setAttribute("aria-pressed", String(next.fullscreen));
        fsBtn.className = next.fullscreen ? "rsi-btn is-active" : "rsi-btn-ghost";
      }
    }
    renderDrawerScrim();
    prevDock = next;
  });

  const unsubLocale = localeStore.subscribe(() => {
    leftAside.setAttribute("aria-label", t("nav.primaryNavigation"));
    rightAside.setAttribute("aria-label", t("nav.workspaceInspector"));
    for (const [index, file] of listedFiles.entries()) {
      const chipEl = attachmentStrip.children[index];
      chipEl?.querySelector("button.rsi-chip-remove")?.setAttribute(
        "aria-label",
        t("composer.removeAttachment", { name: file.name }),
      );
      chipEl?.querySelector("button.rsi-attachment-thumb")?.setAttribute(
        "aria-label",
        `${t("lightbox.open")}: ${file.name}`,
      );
    }
    readingWidth.refreshLabels();
    turnOutline.refreshLabels();
    suggestions.refreshLabels();
    quotePreview.refreshLabels();
    permissionPresets.refreshLabels();
    imageLightbox.refreshLabels();
    removeRemoteSettings = registerRemoteSettings(slots, controller.mux, bridge);
    syncPresetSettings();
    preset.sync();
    panels.localize();
    renderBlankWorkspaceOptions();
    renderLeftSidebar();
    renderTopbar();
    renderComposerLabels();
    updatePlanMode();
    goalBar.localize();
    teamMode.render();
    renderModelOptions();
    renderAttachments();
    renderErrorBanner();
    renderTranscript();
    sessionSurfacesView.sync();
    renderInteractions(true);
    renderRightDock();
    syncStagePanels();
    settingsDialog.rerender();
  });

  const unsubTheme = bindSystemThemeListener(doc, controller.preferences.store, () => sessionSurfacesView.sync());

  readPluginTabs();
  const unsubInspectorSlots = slots.subscribe("sidebar.right.tab", () => {
    readPluginTabs();
    const previous = dock.store.getSnapshot();
    dock.reconcilePluginTabs(pluginTabs);
    if (previous === dock.store.getSnapshot()) {
      renderTopbar();
      renderRightDock();
    }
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
      const canAdjust = (event: KeyboardEvent) => controller.setup.store.getSnapshot().allowed &&
        Boolean(controller.preferences.store.getSnapshot().version) &&
        !(event.target instanceof Element && event.target.closest("[data-terminal-pane]"));
      for (const [id, combo, delta] of [
        ["increase-font-size", "Mod+Equal", 1], ["decrease-font-size", "Mod+Minus", -1],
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
      id: "toggle-left",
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
      handler: searchConversations,
    });
    shortcuts.register({
      id: "add-workspace",
      group: "application",
      label: () => t("workspace.add"),
      defaults: desktopAndWebWinMac("Mod+KeyO", "Mod+Alt+KeyO"),
      allowInInput: true,
      handler: addWorkspaceDirectory,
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
      handler: sessionOpenInApp.openSelected,
    });
    shortcuts.register({
      id: "toggle-right",
      group: "application",
      label: () => t("shortcuts.right"),
      alias: () => t("shortcuts.rightAlias"),
      defaults: desktopAndWebWinMac("Mod+Alt+KeyB", "Mod+Shift+KeyB"),
      allowInInput: true,
      handler: () => { if (panelArea.hidden) toggleInspector(); },
    });
    shortcuts.register({
      id: "new-browser-tab",
      group: "application",
      label: () => t("shortcuts.new-browser-tab"),
      defaults: SIDEBAR_BROWSER_SHORTCUT_DEFAULTS,
      allowInInput: true,
      handler: () => {
        if (!panelArea.hidden || !browserFeatureEnabled) return;
        const id = dock.openBrowserTab();
        mountedBrowsers.get(id)?.handle.focusAddress();
      },
    });
    shortcuts.register({
      id: "find-workspace-file",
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
        if (!readPane?.focusFiles) dock.selectRightTab({kind:"builtin", tab:"files"});
        readPane?.focusFiles?.();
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
        composerForm.requestSubmit(accelerated ? alternateSend : sendBtn);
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
        const state = dock.store.getSnapshot();
        if (!panelArea.hidden && !(state.isCompactViewport && state.leftOpen)) showConversation(true);
        else dock.closeCompactDrawers();
      },
    });
    const onResize = () => {
      const previous = dock.store.getSnapshot();
      dock.syncViewportWidth(window.innerWidth);
      if (dock.store.getSnapshot() === previous) syncInspectorWidth();
      syncStagePanels();
    };
    const startComposition = () => { composing = true; };
    const endComposition = () => { composing = false; compositionEnded = true; };
    const release = () => { compositionEnded = false; };
    const reset = () => { composing = false; release(); };
    const onKey = (ev: KeyboardEvent) => {
      const guarded = isCompositionKey(ev);
      release();
      if (guarded || ev.defaultPrevented || ev.repeat || ev.getModifierState("AltGraph")) return;
      const target = ev.target instanceof Element ? ev.target : null;
      if (modelMenu.matches(":popover-open") || target?.closest(":popover-open")) return;
      const dialog = target?.closest("dialog[open]");
      if (dialog) {
        if (dialog.matches(".rsi-modal")) {
          if (!shortcuts.handleKeyDown(ev, "settings")) settingsDialog.handleKeyDown(ev);
        } else if (dialog.closest(".rsi-shortcuts")) shortcuts.handleKeyDown(ev, "shortcuts");
        return;
      }
      if (suggestions.keyDown(ev)) return;
      if (target === promptInput && (ev.key === "ArrowUp" || ev.key === "ArrowDown") &&
          !ev.shiftKey && !ev.altKey && !ev.ctrlKey && !ev.metaKey && recallPrompt(ev.key === "ArrowUp")) {
        ev.preventDefault();
        return;
      }
      if (shortcuts.handleKeyDown(ev)) return;
      if (target === promptInput && ev.key === "Enter" && !ev.shiftKey && !ev.altKey && !ev.ctrlKey &&
          !ev.metaKey && controller.preferences.store.getSnapshot().web.submit_key === "enter") {
        ev.preventDefault();
        composerForm.requestSubmit(sendBtn);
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
    window.addEventListener("keyup", release, { ...options, capture: true });
    window.addEventListener("blur", reset, options);
    window.addEventListener("keydown", onKey, options);
    shortcuts.connect(listeners.signal);
    window.addEventListener("resize", onResize, options);
    return () => listeners.abort();
  })();

  renderLeftSidebar();
  renderBlankWorkspaceOptions();
  setDraft(controller.store.getSnapshot().draft.text);
  renderTopbar();
  renderComposerLabels();
  renderModelOptions();
  renderAttachments();
  showComposerSlots(slots.activeSessionId);
  renderErrorBanner();
  renderTranscript(false, true);
  sessionSurfacesView.sync();
  renderInteractions();
  renderRightDock();
  syncStagePanels();

  return {
    controller,
    slots,
    dock,
    bridge,
    dispose() {
      if (turnScrollRaf !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(turnScrollRaf);
        turnScrollRaf = null;
      }
      telemetryAbort?.abort();
      panelAbort?.abort();
      clocks.dispose();
      inheritedHistory?.rows.dispose();
      durableRows.dispose();
      liveRows.dispose();
      historySearch?.dispose();
      workspaceBrowser.dispose();
      readingWidth.dispose();
      sessionPanel.dispose();
      turnOutline.dispose();
      quotePreview.dispose();
      searchableModelPicker.dispose();
      permissionPresets.dispose();
      imageLightbox.dispose();
      if (preset.menu.matches(":popover-open")) preset.menu.hidePopover();
      suggestions.dispose();
      settingsDialog.close();
      removePluginSettingsLink();
      removePresetSettings?.();
      childChat.close();
      removeWorkflowRun();
      actionCards.reset();
      removeRemoteSettings();
      removeGeneralSettings();
      unsubComposer();
      unsubDisplay();
      unsubReferences();
      activePanel?.dispose();
      root.querySelector<HTMLDialogElement>("dialog.rsi-feedback[open]")?.close();
      root.querySelector<HTMLDialogElement>("dialog.rsi-shortcuts[open]")?.close();
      unsubscribeObservations?.();
      observations?.dispose();
      planSlot?.dispose();
      goalBar.dispose();
      teamMode.dispose();
      showInputDock(undefined);
      statistics.dispose();
      sessionOpenInApp.dispose();
      readPane?.dispose();
      secondaryDispose?.();
      for (const entry of mountedBrowsers.values()) entry.handle.dispose();
      mountedBrowsers.clear();
      fileTransfers.dispose();
      unsubInspectorSlots();
      sessionSurfacesView.dispose();
      showComposerSlots(undefined);
      showFooterSlots(undefined);
      settingsSlot.show(false);
      showOverlay(undefined);
      panels.unmountActions();
      bottom.show(false);
      sidebarMark.show(false);
      sidebarName.show(false);
      heroMark.show(false);
      unmountRightPlugin();
      unsubKey();
      unsubTitlebarDrag();
      unsubNativeFileDrop();
      unsubBridge();
      unsubTheme();
      unsubLocale();
      unsubDock();
      unsubSetup();
      unsubModel();
      unsubMedia();
      composition.dispose();
      controller.dispose();
    },
  };
}
