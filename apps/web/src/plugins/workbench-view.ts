import { openWorkspacePicker } from "./workspace-picker.ts";
import { mountTasks } from "./tasks.ts";
import { mountWorkspaceFiles } from "./workspace-files.ts";
import { mountPluginWorkspace } from "./plugin-workspace.ts";
import { openHistorySearch } from "./history-search.ts";
import { createUserMessageRenderer } from "../features/secret-mask/user-message.ts";
import { icon, type WorkbenchIcon } from "../primitives/icon.ts";
import { createInspectorDivider } from "../primitives/inspector-divider.ts";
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
import { localeStore, t, type LocaleCode } from "../kernel/i18n.ts";
import { ShortcutRegistry } from "../kernel/shortcuts.ts";
import type { SandboxFramePool } from "../kernel/plugin-sandbox-host.ts";
import { SlotRegistry, type RegisteredSlotContribution } from "../kernel/slots.ts";
import { themeStore } from "../kernel/theme.ts";
import {
  WorkbenchController,
  type BrowserExportWritable,
  type ConversationEntry,
  type SandboxMode,
  type WorkspaceItem,
} from "../models/session-store.ts";
import { modelRouteKey, parseModelRouteKey } from "../models/setup-store.ts";
import { renderSafeMarkdown } from "./markdown.ts";
import { openMessageFeedback } from "./message-feedback.ts";
import {
  createSessionSurfacesCoordinator,
  renderHistoricalSurfaceEntry,
} from "./session-surfaces-view.ts";
import { createSettingsDialogController } from "./settings-view.ts";

export interface MountedWorkbench {
  controller: WorkbenchController;
  slots: SlotRegistry;
  dock: ReturnType<typeof createDockStore>;
  bridge: DesktopBridgeClient;
  dispose(): void;
}

function fillWorkspaceOptions(select: HTMLSelectElement, workspaces: WorkspaceItem[], selected: string | null) {
  select.replaceChildren();
  for (const workspace of workspaces) {
    const option = select.ownerDocument.createElement("option");
    option.value = workspace.id;
    option.textContent = workspace.name;
    option.title = workspace.sshTarget ? `${workspace.sshTarget}:${workspace.path}` : workspace.path;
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
  const controller = options?.controller ?? new WorkbenchController();
  const slots = options?.slots ?? new SlotRegistry();
  const bridge = options?.bridge ?? new DesktopBridgeClient();
  controller.attachDesktopBridge(bridge);
  slots.setActiveSession(controller.store.getSnapshot().activeSessionId);
  const dock = createDockStore(typeof window !== "undefined" ? window.innerWidth : 1440);
  const shortcuts = new ShortcutRegistry();

  let settingsOpener: "configure-models" | "open-settings" = "open-settings";
  let modelScope: "session" | "turn" | "default" = "session";
  const questionDraftAnswers = new Map<string, string[]>();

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
  leftAside.className = "rsi-pane-left";
  leftAside.setAttribute("aria-label", "Primary Navigation");

  const mainArea = doc.createElement("main");
  mainArea.className = "rsi-pane-main";

  const pluginArea = doc.createElement("main");
  pluginArea.className = "rsi-pane-main rsi-plugins";
  pluginArea.setAttribute("aria-labelledby", "rsi-plugins-title");
  pluginArea.hidden = true;
  let disposePlugins: (() => void) | undefined;

  const rightAside = doc.createElement("aside");
  rightAside.id = "rsi-inspector";
  rightAside.className = "rsi-pane-right";
  rightAside.setAttribute("aria-label", "Workspace Inspector");

  const settingsModal = doc.createElement("div");
  settingsModal.className = "rsi-modal-backdrop";
  settingsModal.hidden = true;

  const inspectorSize = createInspectorDivider(shell, rightAside);
  shell.append(drawerScrim, leftAside, mainArea, pluginArea, inspectorSize.divider, rightAside, settingsModal);
  root.replaceChildren(shell);

  const topbar = doc.createElement("header");
  topbar.className = "rsi-topbar";

  const errorBanner = doc.createElement("div");
  errorBanner.className = "rsi-error-banner";
  errorBanner.setAttribute("role", "alert");
  errorBanner.hidden = true;

  const transcript = doc.createElement("section");
  transcript.className = "rsi-transcript";
  transcript.setAttribute("aria-live", "polite");
  transcript.tabIndex = -1;
  const earlierHistory = doc.createElement("button");
  earlierHistory.type = "button";
  earlierHistory.className = "rsi-btn-ghost";
  earlierHistory.dataset.action = "earlier-history";
  earlierHistory.addEventListener("click", () => { void controller.loadEarlierHistory(); });
  transcript.append(earlierHistory);

  const surfaceStrip = doc.createElement("section");
  surfaceStrip.className = "rsi-surface-strip";
  surfaceStrip.dataset.slot = "session.surfaces.transcript_card";
  surfaceStrip.hidden = true;

  const interactionZone = doc.createElement("div");
  interactionZone.className = "rsi-interactions";
  interactionZone.hidden = true;

  const composerForm = doc.createElement("form");
  composerForm.className = "rsi-composer";
  const attachmentStrip = doc.createElement("div");
  attachmentStrip.className = "rsi-attachments";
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

  const sandboxSelect = doc.createElement("select");
  sandboxSelect.className = "rsi-select";
  sandboxSelect.addEventListener("change", () => {
    const val = sandboxSelect.value as SandboxMode;
    controller.store.setState(s => ({ ...s, sandboxMode: val }));
  });

  const modelSelect = doc.createElement("select");
  modelSelect.className = "rsi-select";
  modelSelect.dataset.action = "select-model";
  modelSelect.setAttribute("aria-label", "Model Route");

  const effortSelect = doc.createElement("select");
  effortSelect.className = "rsi-select";
  effortSelect.dataset.action = "select-effort";
  effortSelect.setAttribute("aria-label", "Reasoning Effort");

  const scopeSelect = doc.createElement("select");
  scopeSelect.className = "rsi-select";
  scopeSelect.dataset.action = "select-model-scope";
  scopeSelect.setAttribute("aria-label", "Model Selection Scope");

  const modelMenu = doc.createElement("div");
  modelMenu.className = "rsi-model-menu";
  modelMenu.popover = "auto";
  const modelButton = doc.createElement("button");
  modelButton.type = "button";
  modelButton.className = "rsi-btn-ghost rsi-model-trigger";
  modelButton.dataset.action = "model-options";
  modelButton.popoverTargetElement = modelMenu;
  const modelFields = [modelSelect, effortSelect, scopeSelect].map(select => {
    select.removeAttribute("aria-label");
    const label = doc.createElement("label");
    const name = doc.createElement("span");
    label.append(name, select);
    modelMenu.append(label);
    return name;
  });

  const configureModelBtn = doc.createElement("button");
  configureModelBtn.type = "button";
  configureModelBtn.className = "rsi-btn-ghost rsi-model-trigger";
  configureModelBtn.dataset.action = "configure-models";

  const applyComposerModelChange = () => {
    const parsed = parseModelRouteKey(modelSelect.value);
    if (!parsed) return;
    const effort = effortSelect.value || null;
    const activeSessionId = controller.store.getSnapshot().activeSessionId;
    const effectiveScope = !activeSessionId ? "default" : modelScope;
    if (effectiveScope === "turn") {
      controller.setTurnModelOverride({ model: parsed, reasoning_effort: effort });
    } else if (effectiveScope === "default") {
      controller.setTurnModelOverride(null);
      void controller.setup.setDefaultConversationModel(parsed, effort).then(ok => {
        if (!ok && controller.setup.store.getSnapshot().lastDiagnostic) {
          controller.store.setState(s => ({
            ...s,
            lastError: controller.setup.store.getSnapshot().lastDiagnostic,
          }));
        }
      });
    } else {
      controller.setTurnModelOverride(null);
      void controller.selectSessionModel({ model: parsed, reasoning_effort: effort });
    }
  };

  modelSelect.addEventListener("change", () => {
    effortSelect.value = "";
    applyComposerModelChange();
  });
  effortSelect.addEventListener("change", () => {
    applyComposerModelChange();
  });
  scopeSelect.addEventListener("change", () => {
    const val = scopeSelect.value;
    modelScope = val === "turn" || val === "default" ? val : "session";
    if (modelScope !== "turn") {
      controller.setTurnModelOverride(null);
    }
    renderModelOptions();
  });

  const composerPluginOutlet = doc.createElement("div");
  composerPluginOutlet.className = "rsi-composer-group";
  composerPluginOutlet.dataset.slot = "conversation.composer.toolbar";
  let composerSlotDisposers: Array<() => void> = [];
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

  const renderComposerPluginSlots = () => {
    for (const d of composerSlotDisposers) d();
    composerSlotDisposers = [];
    composerPluginOutlet.replaceChildren();
    const items = slots.contributionsFor("conversation.composer.toolbar");
    composerPluginOutlet.hidden = items.length === 0;
    for (const item of items) {
      const host = doc.createElement("span");
      composerPluginOutlet.appendChild(host);
      composerSlotDisposers.push(
        slots.mountContribution(item, host, `composer:${item.pluginId}:${item.id}`),
      );
    }
  };

  leftComposerActions.append(
    attachBtn,
    sandboxSelect,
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

  rightComposerActions.append(modelButton, modelMenu, configureModelBtn, stopBtn, sendBtn);
  composerControls.append(leftComposerActions, rightComposerActions);
  composerForm.append(attachmentStrip, autocompleteBox, promptInput, composerControls);
  const conversationBody = doc.createElement("div");
  conversationBody.className = "rsi-conversation-body";
  conversationBody.append(transcript, surfaceStrip, interactionZone, composerForm);
  mainArea.append(topbar, errorBanner, conversationBody);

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

  const updateSendButton = () => {
    sendBtn.disabled = !/\S/.test(promptInput.value) && controller.store.getSnapshot().draft.media.getSnapshot().files.length === 0;
  };
  const setDraft = (value: string) => {
    controller.store.getSnapshot().draft.text = value;
    promptInput.value = value;
    updateSendButton();
  };
  promptInput.addEventListener("input", () => {
    controller.store.getSnapshot().draft.text = promptInput.value;
    updateSendButton();
    const atMatch = /(?:^|\s)@([^\s]*)$/.exec(promptInput.value);
    if (atMatch && atMatch[1] !== undefined) {
      void controller.completeFileReference(atMatch[1]);
    } else if (controller.store.getSnapshot().autocompleteSuggestions.length > 0) {
      controller.store.setState(s => ({ ...s, autocompleteSuggestions: [] }));
    }
  });

  composerForm.addEventListener("submit", ev => {
    ev.preventDefault();
    const toSend = promptInput.value;
    const state = controller.store.getSnapshot();
    if (!state.activeSessionId && !state.activeWorkspaceId && !sendBtn.disabled) {
      openWorkspacePicker(shell, controller, "blank");
      return;
    }
    setDraft("");
    void controller.submitPrompt(toSend).then(outcome => {
      if (outcome.restoreText && controller.store.getSnapshot().draft === state.draft && !promptInput.value) {
        setDraft(state.draft.text);
      }
    });
  });

  const renderUserMessage = createUserMessageRenderer();
  let previousTranscriptMode: "chat" | "trajectory" | undefined;
  let previousTranscriptLocale: LocaleCode | undefined;
  const emptyPlaceholderEl = doc.createElement("div");
  emptyPlaceholderEl.className = "rsi-empty-state";
  const emptyHeading = doc.createElement("h2");
  const heroLogo = doc.createElement("img");
  heroLogo.src = "/logo.svg";
  heroLogo.alt = "";
  heroLogo.width = 34;
  heroLogo.height = 25;
  const heroTitle = doc.createElement("span");
  const headingText = doc.createElement("span");
  const previewLabel = doc.createElement("small");
  heroTitle.append(headingText, previewLabel);
  emptyHeading.append(heroLogo, heroTitle);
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
      openWorkspacePicker(shell, controller, "blank");
    }
  });
  workspaceChip.append(icon(doc, "folder"), blankWorkspace);
  const chooseWorkspace = doc.createElement("button");
  chooseWorkspace.type = "button";
  chooseWorkspace.className = "rsi-btn-ghost";
  chooseWorkspace.dataset.action = "choose-workspace";
  chooseWorkspace.addEventListener("click", () => openWorkspacePicker(shell, controller, "blank"));
  emptyPlaceholderEl.append(emptyHeading, emptyWorkspace, chooseWorkspace, workspaceChip);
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

  const settingsDialog = createSettingsDialogController(doc, settingsModal, controller, () => {
    const opener = shell.querySelector<HTMLElement>(`[data-action="${settingsOpener}"]`);
    if (opener?.checkVisibility()) opener.focus();
    else if (pluginArea.hidden) promptInput.focus();
    else pluginArea.querySelector<HTMLElement>("h1")?.focus();
  });

  configureModelBtn.addEventListener("click", () => {
    settingsOpener = "configure-models";
    settingsDialog.open("models", true);
  });

  function showConversation(focus = false) {
    if (pluginArea.hidden) return;
    disposePlugins?.();
    disposePlugins = undefined;
    pluginArea.hidden = true;
    mainArea.hidden = false;
    shell.classList.remove("is-managing-plugins");
    renderLeftSidebar();
    const opener = leftAside.querySelector<HTMLButtonElement>('[data-action="open-plugins"]');
    if (focus) (leftAside.hidden ? promptInput : opener ?? promptInput).focus();
  }
  function openPlugins() {
    if (!pluginArea.hidden) return;
    mainArea.hidden = true;
    pluginArea.hidden = false;
    shell.classList.add("is-managing-plugins");
    if (dock.store.getSnapshot().isCompactViewport) dock.closeCompactDrawers();
    else renderLeftSidebar();
    disposePlugins = mountPluginWorkspace(pluginArea, controller, () => showConversation(true));
  }
  function searchConversations() {
    showConversation();
    openHistorySearch(shell, controller);
  }
  const renderDrawerScrim = () => {
    const dockState = dock.store.getSnapshot();
    drawerScrim.hidden = !(dockState.isCompactViewport && (dockState.leftOpen || (pluginArea.hidden && dockState.rightOpen)));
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
    button.addEventListener("click", () => {
      dock.toggleLeft();
      shell.querySelector<HTMLButtonElement>('[data-action="toggle-navigation"]:not([hidden])')?.focus();
    });
    return button;
  };

  const renderLeftSidebar = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();
    const rail = !dockState.isCompactViewport && !dockState.leftOpen;
    leftAside.hidden = dockState.isCompactViewport && !dockState.leftOpen;
    leftAside.classList.toggle("is-rail", rail);
    const scrollTop = leftAside.querySelector(".rsi-session-scroll")?.scrollTop ?? 0;
    const focused = doc.activeElement instanceof HTMLElement && leftAside.contains(doc.activeElement) ? doc.activeElement.dataset : null;
    leftAside.replaceChildren();
    renderDrawerScrim();
    if (leftAside.hidden) return;

    const newBtn = doc.createElement("button");
    newBtn.type = "button";
    newBtn.className = "rsi-btn rsi-full";
    newBtn.dataset.action = "new-session";
    newBtn.title = t("nav.newSession");
    newBtn.setAttribute("aria-label", t("nav.newSession"));
    newBtn.append(icon(doc, "plus"));
    newBtn.addEventListener("click", () => {
      showConversation();
      if (controller.store.getSnapshot().activeWorkspaceId) void controller.createSession();
      else openWorkspacePicker(shell, controller, "create");
    });

    const pluginsBtn = doc.createElement("button");
    pluginsBtn.type = "button";
    pluginsBtn.className = "rsi-btn-ghost rsi-full";
    pluginsBtn.dataset.action = "open-plugins";
    pluginsBtn.title = t("nav.plugins");
    pluginsBtn.setAttribute("aria-label", pluginsBtn.title);
    if (!pluginArea.hidden) pluginsBtn.setAttribute("aria-current", "page");
    pluginsBtn.append(icon(doc, "plugins"));
    pluginsBtn.addEventListener("click", openPlugins);
    const settingsBtn = doc.createElement("button");
    const searchBtn = doc.createElement("button");
    searchBtn.type = "button";
    searchBtn.className = "rsi-btn-ghost";
    searchBtn.dataset.action = "search-history";
    searchBtn.title = t("history.title");
    searchBtn.setAttribute("aria-label", searchBtn.title);
    searchBtn.append(icon(doc, "search"));
    searchBtn.addEventListener("click", searchConversations);
    settingsBtn.type = "button";
    settingsBtn.className = "rsi-btn-ghost rsi-full";
    settingsBtn.dataset.action = "open-settings";
    settingsBtn.title = t("nav.settings");
    settingsBtn.setAttribute("aria-label", t("nav.settings"));
    settingsBtn.append(icon(doc, "settings"));
    settingsBtn.addEventListener("click", () => {
      settingsOpener = "open-settings";
      settingsDialog.open("models", true);
    });
    if (rail) {
      leftAside.append(navigationToggle(false), newBtn, pluginsBtn, searchBtn, settingsBtn);
      return;
    }
    newBtn.append(t("nav.newSession"));
    pluginsBtn.append(t("nav.plugins"));
    settingsBtn.append(t("nav.settings"));

    const brandBar = doc.createElement("div");
    brandBar.className = "rsi-brand-bar";
    const logoImg = doc.createElement("img");
    logoImg.src = "/logo.svg";
    logoImg.alt = "";
    logoImg.width = 24;
    logoImg.height = 24;
    const brandTitle = doc.createElement("strong");
    brandTitle.textContent = t("app.title");
    const connBadge = doc.createElement("span");
    connBadge.className = state.connected ? "rsi-status-dot is-online" : "rsi-status-dot";
    connBadge.title = state.connected ? t("status.connected") : t("status.reconnecting");
    brandBar.append(logoImg, brandTitle, connBadge);

    brandBar.append(searchBtn, navigationToggle(true));

    const wsSelect = doc.createElement("select");
    wsSelect.dataset.action = "select-workspace";
    wsSelect.className = "rsi-select rsi-full";
    wsSelect.setAttribute("aria-label", t("nav.workspaces"));
    fillWorkspaceOptions(wsSelect, state.workspaces, state.activeWorkspaceId);
    wsSelect.addEventListener("change", () => {
      if (wsSelect.value) controller.selectWorkspace(wsSelect.value);
    });
    const addWorkspace = doc.createElement("button");
    addWorkspace.type = "button";
    addWorkspace.className = "rsi-btn";
    addWorkspace.dataset.action = "add-workspace";
    addWorkspace.title = t("workspace.add");
    addWorkspace.setAttribute("aria-label", t("workspace.add"));
    addWorkspace.append(icon(doc, "plus"));
    addWorkspace.addEventListener("click", () => openWorkspacePicker(shell, controller));
    const workspaceActions = doc.createElement("div");
    workspaceActions.className = "rsi-workspace-actions";
    if (state.workspaces.length) workspaceActions.append(wsSelect);
    else addWorkspace.append(t("workspace.add"));
    workspaceActions.append(addWorkspace);

    const listHeading = doc.createElement("h2");
    listHeading.className = "rsi-section-label";
    listHeading.textContent = t("nav.sessions");

    const sessionContainer = doc.createElement("div");
    sessionContainer.className = "rsi-session-scroll";
    if (state.sessions.length === 0 && !state.recentNext && !state.recentError) {
      const emptyHint = doc.createElement("p");
      emptyHint.className = "rsi-muted-note";
      emptyHint.textContent = t("nav.emptySessions");
      sessionContainer.appendChild(emptyHint);
    } else {
      const sessionList = doc.createElement("ul");
      sessionList.className = "rsi-session-list";
      for (const item of state.sessions) {
        const li = doc.createElement("li");
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.dataset.sessionId = item.sessionId;
        btn.title = item.title;
        const current = pluginArea.hidden && item.sessionId === state.activeSessionId;
        btn.className = current ? "rsi-session-item is-active" : "rsi-session-item";
        if (current) btn.setAttribute("aria-current", "page");
        const titleSpan = doc.createElement("span");
        titleSpan.className = "rsi-session-title";
        titleSpan.textContent = item.title;
        btn.appendChild(titleSpan);
        if (item.attention) {
          const badge = doc.createElement("span");
          badge.className = "rsi-badge-attention";
          badge.textContent = t("nav.attention");
          btn.appendChild(badge);
        }
        btn.addEventListener("click", () => {
          showConversation();
          void controller.selectSession(item.sessionId, item.headerKey ?? null);
          if (dock.store.getSnapshot().isCompactViewport) {
            dock.closeCompactDrawers();
          }
        });
        li.appendChild(btn);
        sessionList.appendChild(li);
      }
      sessionContainer.appendChild(sessionList);
    }
    if (state.recentError) {
      const error = doc.createElement("p");
      error.setAttribute("role", "status");
      error.textContent = state.recentError;
      sessionContainer.append(error);
    }
    if (state.recentNext || state.recentError) {
      const more = doc.createElement("button");
      more.type = "button";
      more.className = "rsi-btn-ghost rsi-full";
      more.dataset.action = "page-sessions";
      more.textContent = t(state.recentError ? "tasks.refresh" : "history.moreTitles");
      more.onclick = async () => {
        more.setAttribute("aria-busy", "true");
        await controller.refreshRecentSessions(state.recentError ? "first" : "next");
        more.removeAttribute("aria-busy");
        const view = controller.store.getSnapshot();
        if (view.recentError || !leftAside.isConnected) return;
        const next = state.recentError ? view.sessions[0] : view.sessions[state.sessions.length];
        const opener = leftAside.querySelector<HTMLElement>('[data-action="page-sessions"]');
        if (doc.activeElement === opener || doc.activeElement === doc.body) {
          const first = next && leftAside.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(next.sessionId)}"]`);
          (first || opener || leftAside.querySelector<HTMLElement>('[data-action="search-history"]'))?.focus();
        }
      };
      sessionContainer.append(more);
    }

    const footer = doc.createElement("div");
    footer.className = "rsi-sidebar-footer";
    const logoutBtn = doc.createElement("button");
    logoutBtn.type = "button";
    logoutBtn.className = "rsi-btn-ghost rsi-full";
    logoutBtn.dataset.action = "logout";
    logoutBtn.textContent = t("nav.disconnect");
    logoutBtn.addEventListener("click", () => {
      void (async () => {
        let deviceId = controller.mux.deviceId;
        if (!deviceId) {
          try {
            deviceId = (await controller.mux.bootstrapIdentity()).deviceId;
          } catch {
            // Proceed to best-effort logout.
          }
        }
        const headers: Record<string, string> = { "x-rsi-csrf": "1" };
        if (deviceId) {
          headers["x-rsi-expected-device"] = deviceId;
        }
        await fetch("/api/v2/logout", {
          method: "POST",
          credentials: "same-origin",
          headers,
        }).catch(() => {});
        location.replace("/");
      })();
    });

    footer.append(settingsBtn, logoutBtn);
    leftAside.append(brandBar, newBtn, pluginsBtn, workspaceActions, listHeading, sessionContainer, footer);
    sessionContainer.scrollTop = scrollTop;
    const selector = focused?.sessionId ? `[data-session-id="${CSS.escape(focused.sessionId)}"]` :
      focused?.action ? `[data-action="${CSS.escape(focused.action)}"]` : null;
    if (selector) leftAside.querySelector<HTMLElement>(selector)?.focus({preventScroll:true});
  };

  const toggleInspector = (tab?: RightDockTab) => {
    dock.toggleRight(tab);
    if (!controller.store.getSnapshot().activeSessionId) {
      const next = dock.store.getSnapshot().rightOpen
        ? rightAside.querySelector<HTMLButtonElement>(".rsi-dock-header button")
        : topbar.querySelector<HTMLButtonElement>('[data-action="workspace-tools"]');
      next?.focus();
    }
  };

  const renderTopbar = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();

    topbar.replaceChildren();
    if (dockState.isCompactViewport && !dockState.leftOpen) topbar.append(navigationToggle(false));
    if (state.activeSessionId) {
      const modeGroup = doc.createElement("div");
      modeGroup.className = "rsi-segmented";
      for (const mode of ["chat", "trajectory"] as const) {
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.className = state.viewMode === mode ? "rsi-seg-btn is-active" : "rsi-seg-btn";
        btn.textContent = t(`view.${mode}`);
        btn.addEventListener("click", () => {
          controller.store.setState(s => ({ ...s, viewMode: mode }));
        });
        modeGroup.appendChild(btn);
      }
      topbar.append(modeGroup);
    }

    const dockToggles = doc.createElement("div");
    dockToggles.className = "rsi-dock-triggers";

    if (state.activeSessionId) {
      for (const fmt of ["markdown", "json"] as const) {
        const expBtn = doc.createElement("button");
        expBtn.type = "button";
        expBtn.className = "rsi-btn-ghost";
        expBtn.dataset.action = `export-${fmt}`;
        expBtn.textContent = `${t("view.export")} (${fmt === "markdown" ? "MD" : "JSON"})`;
        expBtn.addEventListener("click", () => {
          void (async () => {
            if (!bridge.isDesktop) {
              const win = doc.defaultView as
                | (Window & {
                    showSaveFilePicker?: (opts?: Record<string, unknown>) => Promise<{
                      createWritable: () => Promise<BrowserExportWritable>;
                    }>;
                  })
                | null;
              const picker = win?.showSaveFilePicker;
              if (
                typeof picker === "function" &&
                (!win?.navigator?.webdriver ||
                  !Function.prototype.toString.call(picker).includes("[native code]"))
              ) {
                const suggestedName = `${state.activeSessionId}.${fmt === "json" ? "json" : "md"}`;
                let writable: BrowserExportWritable | undefined;
                try {
                  const handle = await picker.call(win, {
                    suggestedName,
                    types: [
                      fmt === "json"
                        ? {
                            description: "JSON Document",
                            accept: { "application/json": [".json"] },
                          }
                        : {
                            description: "Markdown Document",
                            accept: { "text/markdown": [".md"] },
                          },
                    ],
                  });
                  writable = await handle.createWritable();
                } catch (err) {
                  if ((err as { name?: string })?.name === "AbortError") {
                    return;
                  }
                  writable = undefined;
                }
                if (writable) {
                  await controller.exportActiveSession(fmt, { writable });
                  return;
                }
              }
            }
            await controller.exportActiveSession(fmt);
          })();
        });
        dockToggles.appendChild(expBtn);
      }
    }

    const orderedPluginDockContributions = (): RegisteredSlotContribution[] => {
      const seenKeys = new Map<string, RegisteredSlotContribution>();
      for (const item of slots.contributionsFor("sidebar.right.tab")) {
        seenKeys.set(pluginDockKey(item.pluginId, item.id), item);
      }
      return [...seenKeys.values()].sort(
        (a, b) =>
          a.order - b.order || a.pluginId.localeCompare(b.pluginId) || a.id.localeCompare(b.id),
      );
    };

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
        else if (builtin === "terminal") void controller.openTerminal();
      });
      dockToggles.appendChild(btn);
    }

    for (const item of orderedPluginDockContributions()) {
      const key = pluginDockKey(item.pluginId, item.id);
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

    if (!state.activeSessionId) {
      const tools = doc.createElement("button");
      tools.type = "button";
      tools.className = "rsi-btn-ghost";
      tools.dataset.action = "workspace-tools";
      tools.title = t("dock.tools");
      tools.setAttribute("aria-label", tools.title);
      tools.append(icon(doc, "sidebar"));
      dockToggles.classList.add("rsi-inspector-choices");
      dockToggles.popover = "auto";
      dockToggles.firstElementChild?.setAttribute("autofocus", "");
      tools.popoverTargetElement = dockToggles;
      topbar.append(tools);
    }
    topbar.append(dockToggles);
  };

  const renderComposerLabels = () => {
    const state = controller.store.getSnapshot();
    promptInput.placeholder = t("composer.placeholder");
    promptInput.setAttribute("aria-label", t("composer.input"));
    sandboxSelect.setAttribute("aria-label", t("composer.permissions"));
    stopBtn.textContent = t("composer.cancel");
    stopBtn.hidden = !state.activeSessionRunning;
    sendBtn.title = t("composer.send");
    sendBtn.setAttribute("aria-label", sendBtn.title);

    sandboxSelect.replaceChildren();
    for (const [val, key] of [
      ["", "composer.sandbox.default"],
      ["read-only", "composer.sandbox.readOnly"],
      ["workspace-write", "composer.sandbox.workspaceWrite"],
      ["danger-full-access", "composer.sandbox.dangerFullAccess"],
    ] as const) {
      const opt = doc.createElement("option");
      opt.value = val;
      opt.textContent = t(key);
      opt.selected = state.sandboxMode === val;
      sandboxSelect.appendChild(opt);
    }
  };

  const renderModelOptions = () => {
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
    const activeRouteKey = effectiveSelection ? modelRouteKey(effectiveSelection.model) : "";

    modelButton.hidden = configuredModels.length === 0;
    if (configuredModels.length === 0) {
      if (modelMenu.matches(":popover-open")) modelMenu.hidePopover();
      modelSelect.hidden = true;
      effortSelect.hidden = true;
      scopeSelect.hidden = true;
      configureModelBtn.hidden = false;
      configureModelBtn.textContent = t("composer.model.configure");
    } else {
      modelButton.textContent = effectiveSelection?.model.model ?? t("composer.model.label");
      modelButton.title = activeRouteKey || t("composer.model.label");
      modelFields[0]!.textContent = t("composer.model.label");
      modelFields[1]!.textContent = t("composer.effort.label");
      modelFields[2]!.textContent = t("composer.scope.label");
      configureModelBtn.hidden = true;
      modelSelect.hidden = false;
      modelSelect.replaceChildren();

      const seenKeys = new Set<string>();
      if (!activeRouteKey) {
        const placeholderOpt = doc.createElement("option");
        placeholderOpt.value = "";
        placeholderOpt.textContent = t("composer.model.empty");
        placeholderOpt.selected = true;
        modelSelect.appendChild(placeholderOpt);
      }
      for (const route of configuredModels) {
        const rk = modelRouteKey(route);
        seenKeys.add(rk);
        const opt = doc.createElement("option");
        opt.value = rk;
        opt.textContent = rk;
        opt.selected = rk === activeRouteKey;
        modelSelect.appendChild(opt);
      }
      if (activeRouteKey && !seenKeys.has(activeRouteKey)) {
        const unavailOpt = doc.createElement("option");
        unavailOpt.value = activeRouteKey;
        unavailOpt.textContent = `${activeRouteKey} (!)` ;
        unavailOpt.selected = true;
        modelSelect.prepend(unavailOpt);
      }

      if (effectiveSelection?.model && !setupSnap.descriptionsByRoute[activeRouteKey]) {
        void controller.setup.describeModel(effectiveSelection.model);
      }
      const desc = activeRouteKey ? setupSnap.descriptionsByRoute[activeRouteKey] : undefined;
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
      scopeSelect.hidden = !state.activeSessionId;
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

  const renderAttachments = () => {
    const { files, uploading } = controller.store.getSnapshot().draft.media.getSnapshot();
    attachBtn.title = uploading > 0 ? t("composer.uploading") : t("composer.attach");
    attachBtn.setAttribute("aria-label", attachBtn.title);
    attachBtn.setAttribute("aria-busy", String(uploading > 0));
    updateSendButton();
    attachmentStrip.replaceChildren();
    for (const att of files) {
      const chip = doc.createElement("span");
      chip.className = "rsi-chip";
      chip.dataset.fileId = att.id;
      const labelSpan = doc.createElement("span");
      labelSpan.textContent = `${att.name} (${Math.max(1, Math.ceil(att.bytes / 1024))} KiB)`;
      const rmBtn = doc.createElement("button");
      rmBtn.type = "button";
      rmBtn.className = "rsi-chip-remove";
      rmBtn.textContent = "×";
      rmBtn.setAttribute("aria-label", t("composer.removeAttachment", { name: att.name }));
      rmBtn.addEventListener("click", () => controller.removePendingAttachment(att.id));
      chip.append(labelSpan, rmBtn);
      attachmentStrip.appendChild(chip);
    }
  };

  const renderSuggestions = () => {
    const state = controller.store.getSnapshot();
    autocompleteBox.replaceChildren();
    if (state.autocompleteSuggestions.length > 0) {
      autocompleteBox.hidden = false;
      for (const path of state.autocompleteSuggestions) {
        const itemBtn = doc.createElement("button");
        itemBtn.type = "button";
        itemBtn.className = "rsi-autocomplete-item";
        itemBtn.textContent = `@${path}`;
        itemBtn.addEventListener("click", () => {
          setDraft(promptInput.value.replace(/@([^\s]*)$/, `@${path} `));
          controller.store.setState(s => ({ ...s, autocompleteSuggestions: [] }));
          promptInput.focus();
        });
        autocompleteBox.appendChild(itemBtn);
      }
    } else {
      autocompleteBox.hidden = true;
    }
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

  const buildOrUpdateArticle = (
    existing: HTMLElement | null,
    entry: ConversationEntry,
    viewMode: "chat" | "trajectory",
  ): HTMLElement => {
    const article = existing ?? doc.createElement("article");
    article.className = `rsi-entry rsi-entry-${entry.role}`;
    article.dataset.entryId = entry.id;
    if (entry.turnId) {
      article.dataset.turnId = entry.turnId;
    } else {
      delete article.dataset.turnId;
    }

    const prevDetails = article.querySelector("details.rsi-reasoning") as HTMLDetailsElement | null;
    const wasOpen = prevDetails?.open ?? false;
    const toolWasOpen = article.querySelector<HTMLDetailsElement>(".rsi-tool-result")?.open ?? false;
    const focusedAction = existing?.contains(doc.activeElement)
      ? (doc.activeElement as HTMLElement).dataset.messageAction : undefined;
    article.replaceChildren();

    if (entry.reasoning && viewMode === "trajectory") {
      const details = doc.createElement("details");
      details.className = "rsi-reasoning";
      details.open = wasOpen;
      const summary = doc.createElement("summary");
      summary.textContent = t("message.reasoning");
      const pre = doc.createElement("pre");
      pre.textContent = entry.reasoning;
      details.append(summary, pre);
      article.appendChild(details);
    }

    const body = doc.createElement("div");
    body.className = "rsi-entry-body";
    article.appendChild(body);
    if (entry.role === "user") {
      renderUserMessage(body, entry.text);
      const copy = messageAction("copy", t("message.copy"), () => void bridge.copyText(entry.text));
      copy.classList.add("rsi-copy-message");
      article.append(copy);
    } else if (entry.role === "tool") {
      const result = doc.createElement("details");
      result.className = "rsi-tool-result";
      result.open = toolWasOpen;
      const summary = doc.createElement("summary");
      summary.textContent = (entry.toolName || t("tool.result")) + (entry.isError ? " · " + t("tool.failed") : "");
      const pre = doc.createElement("pre");
      const renderOutput = () => {
        if (!result.open || pre.hasChildNodes()) return;
        const content = entry.toolResult?.content;
        const text = Array.isArray(content)
          ? content.flatMap(block => block?.type === "text" && typeof block.text === "string" ? [block.text] : []).join("\n")
          : "";
        pre.textContent = text || JSON.stringify(entry.toolResult ?? entry.text, null, 2);
      };
      result.addEventListener("toggle", renderOutput);
      renderOutput();
      result.append(summary, pre);
      body.append(result);
    } else {
      renderSafeMarkdown(body, entry.text, code => void bridge.copyText(code));
    }

    if (entry.role === "tool" && entry.historicalSurface) {
      article.appendChild(renderHistoricalSurfaceEntry(doc, entry.historicalSurface));
    }

    if (entry.role === "assistant" && !entry.streaming) {
      const actions = doc.createElement("div");
      actions.className = "rsi-entry-actions";
      actions.append(messageAction("copy", t("message.copy"), () => void bridge.copyText(entry.text)));
      if (entry.factSeq && controller.store.getSnapshot().activeHeaderKey) {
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

      article.appendChild(actions);
    }
    if (focusedAction) {
      article.querySelector<HTMLElement>(`[data-message-action="${CSS.escape(focusedAction)}"]`)?.focus({ preventScroll: true });
    }

    return article;
  };

  const makeTranscriptRows = () => {
    const root = doc.createElement("div");
    root.className = "rsi-transcript-rows";
    transcript.append(root);
    const reconciledEntries = new Map<string, { el: HTMLElement; entry: ConversationEntry }>();
    let previous: ConversationEntry[] | undefined;
    return (entries: ConversationEntry[], mode: "chat" | "trajectory", presentationChanged: boolean) => {
      if (previous === entries && !presentationChanged) return reconciledEntries.size;
      previous = entries;
      const visibleEntries = mode === "chat"
        ? entries.filter(e => e.role !== "tool" && !(e.role === "assistant" && !e.text.trim() && !e.streaming))
        : entries;
      const activeIds = new Set(visibleEntries.map(e => e.id));
      for (const [id, rec] of reconciledEntries) {
        if (!activeIds.has(id)) {
          rec.el.remove();
          reconciledEntries.delete(id);
        }
      }

      let cursor: ChildNode | null = root.firstChild;
      for (const entry of visibleEntries) {
        const existing = reconciledEntries.get(entry.id);
        let el: HTMLElement;
        if (existing) {
          el = existing.el;
          if (presentationChanged || existing.entry !== entry) {
            buildOrUpdateArticle(el, entry, mode);
            existing.entry = entry;
          }
        } else {
          el = buildOrUpdateArticle(null, entry, mode);
          reconciledEntries.set(entry.id, { el, entry });
        }
        if (el !== cursor) {
          root.insertBefore(el, cursor);
        } else {
          cursor = cursor.nextSibling;
        }
      }

      return reconciledEntries.size;
    };
  };
  const renderDurableRows = makeTranscriptRows();
  const renderLiveRows = makeTranscriptRows();

  const renderTranscript = (prepended = false) => {
    const state = controller.store.getSnapshot();
    const locale = localeStore.getSnapshot();
    const nearBottom = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight <= 48;
    const anchor = prepended ? transcript.querySelector<HTMLElement>("[data-entry-id]") : null;
    const anchorTop = anchor?.getBoundingClientRect().top;
    const previousHeight = prepended ? transcript.scrollHeight : 0;
    const transferFocus = doc.activeElement === earlierHistory && state.earlierHistoryBefore === null;
    earlierHistory.hidden = state.earlierHistoryBefore === null;
    earlierHistory.setAttribute("aria-disabled", String(state.loadingEarlierHistory));
    earlierHistory.textContent = t("history.earlier");
    const presentationChanged = previousTranscriptMode !== state.viewMode || previousTranscriptLocale !== locale;
    previousTranscriptMode = state.viewMode;
    previousTranscriptLocale = locale;
    const durable = renderDurableRows(state.entries, state.viewMode, presentationChanged);
    const live = renderLiveRows(state.liveEntries, state.viewMode, presentationChanged);
    const empty = durable + live === 0;
    mainArea.classList.toggle("rsi-new-conversation", !state.activeSessionId && empty);
    if (empty) {
      headingText.textContent = t("empty.heading");
      previewLabel.textContent = t("empty.preview");
      heroLogo.hidden = previewLabel.hidden = Boolean(state.activeSessionId);
      emptyWorkspace.textContent = state.workspaces.find(ws => ws.id === state.activeWorkspaceId)?.name ?? state.activeWorkspace;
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
      if (prepended) {
        transcript.scrollTop += anchor?.isConnected && anchorTop !== undefined
          ? anchor.getBoundingClientRect().top - anchorTop : transcript.scrollHeight - previousHeight;
      } else if (nearBottom) transcript.scrollTop = transcript.scrollHeight;
    }
    if (transferFocus) transcript.focus({ preventScroll: true });
  };

  const renderInteractions = () => {
    const { approvals, questions } = controller.store.getSnapshot();
    interactionZone.replaceChildren();
    if (approvals.length === 0 && questions.length === 0) {
      interactionZone.hidden = true;
      return;
    }
    interactionZone.hidden = false;

    for (const app of approvals) {
      const card = doc.createElement("div");
      card.className = "rsi-interaction-card";
      card.dataset.approvalId = app.id;
      const title = doc.createElement("strong");
      title.textContent = `${t("approval.title")}: ${app.toolName}`;
      const summary = doc.createElement("p");
      summary.textContent = app.summary;
      const bar = doc.createElement("div");
      bar.className = "rsi-composer-group";
      const allowBtn = doc.createElement("button");
      allowBtn.type = "button";
      allowBtn.className = "rsi-btn rsi-btn-primary";
      allowBtn.dataset.action = "approve-tool";
      allowBtn.textContent = t("approval.approve");
      allowBtn.addEventListener("click", () => void controller.answerApproval(app.id, true));
      const denyBtn = doc.createElement("button");
      denyBtn.type = "button";
      denyBtn.className = "rsi-btn rsi-btn-danger";
      denyBtn.dataset.action = "deny-tool";
      denyBtn.textContent = t("approval.deny");
      denyBtn.addEventListener("click", () => void controller.answerApproval(app.id, false));
      bar.append(allowBtn, denyBtn);
      card.append(title, summary, bar);
      interactionZone.appendChild(card);
    }

    const activeQuestionIds = new Set(questions.map(q => q.id));
    for (const key of questionDraftAnswers.keys()) {
      if (!activeQuestionIds.has(key)) {
        questionDraftAnswers.delete(key);
      }
    }

    for (const q of questions) {
      const card = doc.createElement("form");
      card.className = "rsi-interaction-card";
      card.dataset.questionId = q.id;
      const title = doc.createElement("strong");
      title.textContent = t("question.title");
      card.appendChild(title);

      const drafts = questionDraftAnswers.get(q.id) ?? q.questions.map(() => "");
      questionDraftAnswers.set(q.id, drafts);
      const inputs: HTMLInputElement[] = [];

      q.questions.forEach((item, idx) => {
        const block = doc.createElement("div");
        block.className = "rsi-field";
        const prompt = doc.createElement("p");
        prompt.textContent = item.header ? `${item.header}: ${item.prompt}` : item.prompt;
        block.appendChild(prompt);

        const input = doc.createElement("input");
        input.type = "text";
        input.className = "rsi-input";
        input.placeholder = t("question.placeholder");
        input.value = drafts[idx] ?? "";
        input.setAttribute("aria-label", item.prompt);
        input.addEventListener("input", () => {
          drafts[idx] = input.value;
        });

        if (item.options.length > 0) {
          const optBar = doc.createElement("div");
          optBar.className = "rsi-composer-group";
          for (const optText of item.options) {
            const optBtn = doc.createElement("button");
            optBtn.type = "button";
            optBtn.className = "rsi-btn";
            optBtn.textContent = optText;
            optBtn.addEventListener("click", () => {
              input.value = optText;
              drafts[idx] = optText;
            });
            optBar.appendChild(optBtn);
          }
          block.appendChild(optBar);
        }

        block.appendChild(input);
        inputs.push(input);
        card.appendChild(block);
      });

      const submitBtn = doc.createElement("button");
      submitBtn.type = "submit";
      submitBtn.className = "rsi-btn rsi-btn-primary";
      submitBtn.textContent = t("question.submit");
      card.addEventListener("submit", ev => {
        ev.preventDefault();
        const values = inputs.map(inp => inp.value);
        void controller.answerQuestion(q.id, values).then(ok => {
          if (ok) {
            questionDraftAnswers.delete(q.id);
          }
        });
      });
      card.appendChild(submitBtn);
      interactionZone.appendChild(card);
    }
  };

  let readPane: { tab: "files" | "tasks"; sessionId: string | null; headerKey: string | null; locale: LocaleCode; dispose: () => void } | undefined;
  const labelTerminalButton = (button: HTMLButtonElement, open: boolean) => {
    button.className = open ? "rsi-btn rsi-btn-danger" : "rsi-btn rsi-btn-primary";
    button.dataset.action = open ? "close-terminal" : "open-terminal";
    button.textContent = open ? t("terminal.close") : t("terminal.open");
  };
  const renderRightDock = () => {
    const state = controller.store.getSnapshot();
    const dockState = dock.store.getSnapshot();
    rightAside.hidden = !dockState.rightOpen;
    inspectorSize.divider.hidden = rightAside.hidden;
    inspectorSize.divider.setAttribute("aria-label", t("dock.resize"));
    renderDrawerScrim();
    if (readPane) {
      if (dockState.rightOpen && dockState.rightTab.kind === "builtin" && dockState.rightTab.tab === readPane.tab &&
          readPane.sessionId === state.activeSessionId && readPane.headerKey === state.activeHeaderKey &&
          readPane.locale === localeStore.getSnapshot()) return;
      readPane.dispose();
      readPane = undefined;
    }
    if (!dockState.rightOpen) {
      unmountRightPlugin();
      rightAside.replaceChildren();
      return;
    }

    if (dockState.rightTab.kind === "plugin") {
      const pluginKey = dockState.rightTab.key;
      const activePluginContribution = slots
        .contributionsFor("sidebar.right.tab")
        .find(c => pluginDockKey(c.pluginId, c.id) === pluginKey);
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

      const header = doc.createElement("div");
      header.className = "rsi-dock-header";
      const title = doc.createElement("strong");
      title.textContent = truncateDockTabTitle(rawTitle, 24);
      title.title = rawTitle;
      const closeBtn = doc.createElement("button");
      closeBtn.type = "button";
      closeBtn.className = "rsi-btn-ghost";
      closeBtn.textContent = "✕";
      closeBtn.setAttribute("aria-label", t("settings.close"));
      closeBtn.addEventListener("click", () => toggleInspector());
      header.append(title, closeBtn);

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
      rightAside.append(header, content);
      return;
    }

    unmountRightPlugin();
    rightAside.replaceChildren();

    const header = doc.createElement("div");
    header.className = "rsi-dock-header";
    const title = doc.createElement("strong");
    title.textContent = t(`dock.${dockState.rightTab.tab}`);
    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-btn-ghost";
    closeBtn.textContent = "✕";
    closeBtn.setAttribute("aria-label", t("settings.close"));
    closeBtn.addEventListener("click", () => toggleInspector());
    header.append(title, closeBtn);

    const content = doc.createElement("div");
    content.className = "rsi-dock-body";

    const activeBuiltinTab = dockState.rightTab.tab;
    if (activeBuiltinTab === "files") {
      const { activeSessionId: sessionId, activeHeaderKey: headerKey } = state;
      if (sessionId && headerKey) {
        readPane = {
          tab: "files", sessionId, headerKey, locale: localeStore.getSnapshot(),
          dispose: mountWorkspaceFiles(content, controller.mux, { session_id: sessionId, header_key: headerKey }),
        };
      } else {
        content.textContent = t("files.session");
      }
    } else if (activeBuiltinTab === "review") {
      if (state.reviewFiles.length > 0) {
        const fileSelect = doc.createElement("select");
        fileSelect.className = "rsi-select rsi-full";
        fileSelect.setAttribute("aria-label", t("dock.review"));
        for (const rf of state.reviewFiles) {
          const opt = doc.createElement("option");
          opt.value = rf.path;
          opt.textContent = `${rf.path} (+${rf.added} -${rf.removed})`;
          opt.selected = rf.path === state.reviewFile;
          fileSelect.appendChild(opt);
        }
        fileSelect.addEventListener("change", () => {
          if (fileSelect.value) {
            void controller.loadDiffReview(fileSelect.value);
          }
        });
        content.appendChild(fileSelect);
      }

      if (state.reviewStatus === "expired") {
        const alert = doc.createElement("p");
        alert.setAttribute("role", "status");
        alert.textContent = t("review.expired");
        content.appendChild(alert);
      } else if (state.reviewHunks.length === 0) {
        const empty = doc.createElement("p");
        empty.textContent = t("review.empty");
        content.appendChild(empty);
      } else {
        for (const hunk of state.reviewHunks) {
          const section = doc.createElement("section");
          section.className = "rsi-diff-hunk";
          const hHeader = doc.createElement("div");
          hHeader.className = "rsi-diff-header";
          hHeader.textContent = hunk.header;
          section.appendChild(hHeader);
          if (hunk.truncation === "line_too_long") {
            const warn = doc.createElement("div");
            warn.className = "rsi-diff-warn";
            warn.textContent = t("review.truncatedLine");
            section.appendChild(warn);
          }
          const pre = doc.createElement("pre");
          pre.className = "rsi-diff-lines";
          for (const line of hunk.lines) {
            const row = doc.createElement("div");
            row.className = `rsi-diff-line rsi-diff-${line.kind}`;
            const prefix = line.kind === "add" ? "+" : line.kind === "del" ? "-" : " ";
            row.textContent = `${prefix}${line.text}`;
            pre.appendChild(row);
          }
          section.appendChild(pre);
          content.appendChild(section);
        }
      }
    } else if (activeBuiltinTab === "terminal") {
      const termToolbar = doc.createElement("div");
      termToolbar.className = "rsi-composer-group";
      const toggleTermBtn = doc.createElement("button");
      toggleTermBtn.type = "button";
      labelTerminalButton(toggleTermBtn, state.terminalOpen);
      toggleTermBtn.addEventListener("click", () => {
        if (controller.store.getSnapshot().terminalOpen) {
          void controller.closeTerminal();
        } else {
          void controller.openTerminal();
        }
      });
      termToolbar.appendChild(toggleTermBtn);

      const pre = doc.createElement("pre");
      pre.className = "rsi-terminal-view";
      pre.dataset.testid = "terminal-output";
      pre.textContent = state.terminalOutput;

      const cmdForm = doc.createElement("form");
      cmdForm.className = "rsi-terminal-form";
      const cmdInput = doc.createElement("input");
      cmdInput.type = "text";
      cmdInput.className = "rsi-input";
      cmdInput.name = "terminal-command";
      cmdInput.placeholder = t("terminal.placeholder");
      cmdInput.setAttribute("aria-label", t("terminal.placeholder"));
      const runBtn = doc.createElement("button");
      runBtn.type = "submit";
      runBtn.className = "rsi-btn rsi-btn-primary";
      runBtn.textContent = t("terminal.send");
      cmdForm.append(cmdInput, runBtn);
      cmdForm.addEventListener("submit", ev => {
        ev.preventDefault();
        const cmd = cmdInput.value;
        if (!cmd.trim()) return;
        cmdInput.value = "";
        void controller.sendTerminalCommand(cmd);
      });

      content.append(termToolbar, pre, cmdForm);
    } else {
      const { activeSessionId: sessionId, activeHeaderKey: headerKey } = state;
      readPane = {
        tab: "tasks", sessionId, headerKey, locale: localeStore.getSnapshot(),
        dispose: mountTasks(content, controller.mux, sessionId && headerKey ? {session_id: sessionId, header_key: headerKey} : null),
      };
    }

    rightAside.append(header, content);
  };

  let prevModel = controller.store.getSnapshot();
  let prevSetup = controller.setup.store.getSnapshot();
  let prevDock = dock.store.getSnapshot();

  let unsubMedia = controller.store.getSnapshot().draft.media.subscribe(renderAttachments);
  const unsubModel = controller.store.subscribe(() => {
    const next = controller.store.getSnapshot();
    if (next.draft !== prevModel.draft) {
      unsubMedia();
      unsubMedia = next.draft.media.subscribe(renderAttachments);
      setDraft(next.draft.text);
      renderAttachments();
    }
    const sessionChanged = next.activeSessionId !== prevModel.activeSessionId;
    if (sessionChanged || next.workspaces !== prevModel.workspaces) renderBlankWorkspaceOptions();
    if (sessionChanged) {
      if (modelScope === "turn") {
        modelScope = "session";
      }
      slots.setActiveSession(next.activeSessionId);
      renderComposerPluginSlots();
    }
    if (
      next.workspaces !== prevModel.workspaces ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.sessions !== prevModel.sessions ||
      next.recentNext !== prevModel.recentNext || next.recentError !== prevModel.recentError ||
      sessionChanged ||
      next.connected !== prevModel.connected
    ) {
      renderLeftSidebar();
    }
    if (sessionChanged || next.viewMode !== prevModel.viewMode) renderTopbar();
    if (next.activeSessionRunning !== prevModel.activeSessionRunning) stopBtn.hidden = !next.activeSessionRunning;
    if (next.sandboxMode !== prevModel.sandboxMode) sandboxSelect.value = next.sandboxMode;
    if (next.autocompleteSuggestions !== prevModel.autocompleteSuggestions) renderSuggestions();
    if (sessionChanged || next.sessionModelSelection !== prevModel.sessionModelSelection ||
        next.turnModelOverride !== prevModel.turnModelOverride) {
      if (!next.turnModelOverride && prevModel.turnModelOverride && modelScope === "turn") modelScope = "session";
      renderModelOptions();
    }
    if (next.lastError !== prevModel.lastError) {
      renderErrorBanner();
    }
    if (
      sessionChanged ||
      next.entries !== prevModel.entries ||
      next.liveEntries !== prevModel.liveEntries ||
      next.loadingEarlierHistory !== prevModel.loadingEarlierHistory ||
      next.earlierHistoryBefore !== prevModel.earlierHistoryBefore ||
      next.viewMode !== prevModel.viewMode ||
      next.workspaces !== prevModel.workspaces ||
      next.activeWorkspaceId !== prevModel.activeWorkspaceId ||
      next.activeWorkspace !== prevModel.activeWorkspace
    ) {
      renderTranscript(!sessionChanged && prevModel.loadingEarlierHistory && next.entries !== prevModel.entries &&
        next.earlierHistoryBefore !== prevModel.earlierHistoryBefore);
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
    const {rightOpen, rightTab} = dock.store.getSnapshot();
    const tab = rightOpen && rightTab.kind === "builtin" ? rightTab.tab : null;
    const reviewChanged = next.reviewStatus !== prevModel.reviewStatus || next.reviewFiles !== prevModel.reviewFiles ||
      next.reviewFile !== prevModel.reviewFile || next.reviewHunks !== prevModel.reviewHunks;
    if (sessionChanged || next.activeHeaderKey !== prevModel.activeHeaderKey ||
        (tab === "review" && reviewChanged)) {
      renderRightDock();
    } else if (tab === "terminal") {
      if (next.terminalOutput !== prevModel.terminalOutput) {
        const output = rightAside.querySelector(".rsi-terminal-view");
        if (output) output.textContent = next.terminalOutput;
      }
      if (next.terminalOpen !== prevModel.terminalOpen) {
        const button = rightAside.querySelector<HTMLButtonElement>('[data-action="open-terminal"], [data-action="close-terminal"]');
        if (button) labelTerminalButton(button, next.terminalOpen);
      }
    }
    prevModel = next;
  });

  const unsubSetup = controller.setup.store.subscribe(() => {
    const nextSetup = controller.setup.store.getSnapshot();
    if (nextSetup.allowed !== prevSetup.allowed) sessionSurfacesView.sync();
    if (
      nextSetup.allowed !== prevSetup.allowed ||
      nextSetup.configuredModels !== prevSetup.configuredModels ||
      nextSetup.descriptionsByRoute !== prevSetup.descriptionsByRoute ||
      nextSetup.defaultModel !== prevSetup.defaultModel ||
      nextSetup.defaultReasoningEffort !== prevSetup.defaultReasoningEffort
    ) {
      renderModelOptions();
    }
    if (settingsDialog.isOpen) {
      settingsDialog.rerender();
    }
    prevSetup = nextSetup;
  });

  const unsubDock = dock.store.subscribe(() => {
    const next = dock.store.getSnapshot();
    if (
      next.leftOpen !== prevDock.leftOpen ||
      next.isCompactViewport !== prevDock.isCompactViewport
    ) {
      renderLeftSidebar();
    }
    if (
      next.rightOpen !== prevDock.rightOpen ||
      !rightDockTabEquals(next.rightTab, prevDock.rightTab) ||
      next.isCompactViewport !== prevDock.isCompactViewport
    ) {
      renderTopbar();
      renderRightDock();
    }
    renderDrawerScrim();
    prevDock = next;
  });

  const unsubLocale = localeStore.subscribe(() => {
    renderBlankWorkspaceOptions();
    renderLeftSidebar();
    renderTopbar();
    renderComposerLabels();
    renderModelOptions();
    renderAttachments();
    renderErrorBanner();
    renderTranscript();
    sessionSurfacesView.sync();
    renderInteractions();
    renderRightDock();
    if (settingsDialog.isOpen) settingsDialog.rerender();
  });

  const unsubTheme = themeStore.subscribe(() => {
    sessionSurfacesView.sync();
    if (settingsDialog.isOpen) settingsDialog.rerender();
  });

  const unsubSlots = slots.store.subscribe(() => {
    const availablePluginKeys = new Set(
      slots.contributionsFor("sidebar.right.tab").map(c => pluginDockKey(c.pluginId, c.id)),
    );
    dock.reconcilePluginTabs(availablePluginKeys);
    renderTopbar();
    renderComposerPluginSlots();
    renderRightDock();
  });

  const unsubBridge = bridge.bindLifecycle();

  const unsubKey = (() => {
    if (typeof window === "undefined") return () => {};
    shortcuts.register({
      id: "send-prompt",
      combo: "Mod+Enter",
      target: promptInput,
      handler: () => composerForm.requestSubmit(),
    });
    shortcuts.register({
      id: "search-history",
      combo: "Mod+k",
      allowInInput: true,
      handler: searchConversations,
    });
    shortcuts.register({
      id: "toggle-left",
      combo: "Mod+b",
      handler: () => dock.toggleLeft(),
    });
    shortcuts.register({
      id: "toggle-right",
      combo: "Mod+j",
      handler: () => { if (pluginArea.hidden) dock.toggleRight(); },
    });
    shortcuts.register({
      id: "close-modal",
      combo: "Escape",
      allowInInput: true,
      handler: () => {
        const state = dock.store.getSnapshot();
        if (!pluginArea.hidden && !(state.isCompactViewport && state.leftOpen)) showConversation(true);
        else dock.closeCompactDrawers();
      },
    });
    const onResize = () => {
      inspectorSize.sync(window.innerWidth);
      dock.syncViewportWidth(window.innerWidth);
    };
    let composing = false;
    let compositionEnded = false;
    const startComposition = () => { composing = true; };
    const endComposition = () => { composing = false; compositionEnded = true; };
    const release = () => { compositionEnded = false; };
    const reset = () => { composing = false; release(); };
    const onKey = (ev: KeyboardEvent) => {
      const guarded = composing || compositionEnded || ev.isComposing || ev.keyCode === 229;
      release();
      if (guarded || ev.defaultPrevented || ev.repeat || ev.getModifierState("AltGraph")) return;
      if (modelMenu.matches(":popover-open") || (ev.target instanceof Element && ev.target.closest("dialog[open], :popover-open"))) return;
      if (settingsDialog.isOpen) settingsDialog.handleKeyDown(ev);
      else shortcuts.handleKeyDown(ev);
    };
    const listeners = new AbortController();
    const options = { signal: listeners.signal };
    window.addEventListener("compositionstart", startComposition, { ...options, capture: true });
    window.addEventListener("compositionend", endComposition, { ...options, capture: true });
    window.addEventListener("keyup", release, { ...options, capture: true });
    window.addEventListener("blur", reset, options);
    window.addEventListener("keydown", onKey, options);
    inspectorSize.sync(window.innerWidth);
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
  renderSuggestions();
  renderComposerPluginSlots();
  renderErrorBanner();
  renderTranscript();
  sessionSurfacesView.sync();
  renderInteractions();
  renderRightDock();

  return {
    controller,
    slots,
    dock,
    bridge,
    dispose() {
      disposePlugins?.();
      root.querySelector<HTMLDialogElement>("dialog.rsi-feedback[open]")?.close();
      readPane?.dispose();
      sessionSurfacesView.dispose();
      for (const d of composerSlotDisposers) d();
      unmountRightPlugin();
      unsubKey();
      unsubBridge();
      unsubSlots();
      unsubTheme();
      unsubLocale();
      unsubDock();
      unsubSetup();
      unsubModel();
      unsubMedia();
      controller.dispose();
    },
  };
}
