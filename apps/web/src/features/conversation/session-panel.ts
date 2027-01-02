import { contextReading, formatGroupedCount } from "./usage-labels.ts";
import type { SessionMetrics } from "../../models/usage.ts";
import type { TeamSummary, SessionPanelDetails, McpSummary, Subagent } from "../../models/session-observations.ts";
import { foldPanelGroups, panelHeading } from "./panel-activity.ts";
import { createPanelSections } from "./section-order.ts";
import { createSharedTasks } from "./shared-tasks.ts";
import { createSessionActivity, type ActivitySlots } from "./session-activity.ts";
import { localeStore, sandboxLabels, t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { copyButton, type CopyText } from "../../primitives/copy-button.ts";
import { directoryLabel } from "../../primitives/path-label.ts";
import type { SlotAuthorityHandle, SlotRegistry } from "../../kernel/slots.ts";
import { slotList } from "../../plugins/slot-list.ts";
import { TRANSCRIPT_VIEWS, type TranscriptViewMode } from "../../models/client-preferences.ts";
import { displayWorkspaceName } from "../../models/navigation.ts";
import type { SandboxMode, WorkspaceItem, WorkspaceLocation, WorkbenchController } from "../../models/session-store.ts";

export const SESSION_PANEL_PINNED_KEY = "rsi.sessionPanel.pinned";
export const SESSION_PANEL_DOCK_RESERVE = 348;
export const SESSION_PANEL_START_CLEARANCE = 32;

export interface SessionPanelStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

export interface SessionPanelViewData {
  sessionId: string | null;
  viewMode: "chat" | "trajectory";
  cwd?: string;
  workspace?: WorkspaceItem;
  location?: WorkspaceLocation;
  workspacePluginCount: number;
  activeSessionRunning: boolean;
  runningSubagents?: number;
  waitingForInput?: boolean;
  foldMode: TranscriptViewMode;
  telemetry: SessionMetrics | null;
  details?: SessionPanelDetails;
}

function hasDockRoom(viewportWidth: number, readingWidth: number): boolean {
  return viewportWidth >= readingWidth + SESSION_PANEL_DOCK_RESERVE + SESSION_PANEL_START_CLEARANCE;
}

function defaultStorage(): SessionPanelStorage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

export interface SessionPanelController {
  readonly toggleButton: HTMLButtonElement;
  readonly panel: HTMLElement;
  dismissOverlay(): void;
  refreshTools(): void;
  getLayoutMode(): "closed" | "docked" | "overlay";
  releaseSession(): void;
  hasNativeBody(): boolean;
  detailsVisible(): boolean;
  setFoldMode(mode: TranscriptViewMode): void;
  setSandbox(mode: SandboxMode): void;
  setTeam(target: string | undefined, board?: TeamSummary): void;
  showJobs(jobs?: JobGroup): void;
  update(data: SessionPanelViewData): void;
  resize(viewportWidth: number, readingWidth: number): void;
  dispose(): void;
}

interface JobGroup {
  region: HTMLElement;
  active: number;
  total: number;
  fold(collapsed?: boolean): void;
}

export interface SessionPanelOptions {
  doc: Document;
  storage?: SessionPanelStorage | null;
  slots: SlotRegistry;
  panelSlots?: ActivitySlots & {
    "conversation.session.panel.section.actions"?: SlotAuthorityHandle;
    "conversation.chat.aside"?: SlotAuthorityHandle;
    "conversation.session.panel.activity.icon"?: SlotAuthorityHandle;
  };
  editWorkspace: (workspace: WorkspaceItem) => void;
  copyText: CopyText;
  resolveFolderReveal(): Promise<((path: string) => Promise<void>) | undefined>;
  onSelectSubagent: (agent: Subagent) => void;
  onInspectSubagent?: (agent: Subagent) => void;
  onSelectFoldMode: (mode: TranscriptViewMode) => void;
  onEndInsetChange?: (insetPx: number) => void;
  onVisibilityChange?: (visible: boolean) => void;
  onDetailsOpen?: () => void;
  readTeamTasks: WorkbenchController["readTeamTasks"];
  readMcpSummary?: (signal: AbortSignal) => Promise<McpSummary | null>;
}

export function createSessionPanel(options: SessionPanelOptions): SessionPanelController {
  const { doc, onSelectFoldMode, onEndInsetChange, onVisibilityChange, onInspectSubagent } = options;
  const storage = options.storage === undefined ? defaultStorage() : options.storage;

  let pinned: boolean | undefined;
  function readPinned() {
    try {
      return storage?.getItem(SESSION_PANEL_PINNED_KEY) !== "0";
    } catch {
      return true;
    }
  }
  let layoutMode: "closed" | "docked" | "overlay" = "closed";
  let fits = false;
  let locale = localeStore.getSnapshot();
  let lastData: SessionPanelViewData = {
    sessionId: null,
    viewMode: "chat",
    workspacePluginCount: 0,
    activeSessionRunning: false,
    foldMode: "standard",
    telemetry: null,
  };

  const toggleButton = doc.createElement("button");
  toggleButton.type = "button";
  toggleButton.className = "rsi-btn-ghost rsi-session-panel-toggle";
  toggleButton.dataset.action = "toggle-session-panel";
  toggleButton.setAttribute("aria-expanded", "false");
  toggleButton.hidden = true;
  const toggleBadge = doc.createElement("span");
  toggleBadge.className = "rsi-session-panel-badge";
  toggleBadge.hidden = true;
  const listIcon = icon(doc, "list");
  const turnIcon = icon(doc, "activity");
  const agentIcon = icon(doc, "team");
  const source = doc.createElement("span");
  source.className = "rsi-island-source";
  let currentGlyph: Element = listIcon;
  let customIcon: HTMLElement | null = null;
  function showGlyph(glyph: Element) {
    if (currentGlyph === glyph) return;
    currentGlyph = glyph;
    toggleButton.replaceChildren(glyph, source, toggleBadge);
  }
  toggleButton.append(listIcon, source, toggleBadge);
  const activityIcon = options.panelSlots?.["conversation.session.panel.activity.icon"]?.mountOutlet(doc.createElement("span"), {
    entryKey:"subagents", visible:false,
    onSelection(host) {
      customIcon = host;
      if (host || currentGlyph !== listIcon) showGlyph(host ?? agentIcon);
    },
  });
  activityIcon?.element.setAttribute("aria-hidden", "true");

  const panel = doc.createElement("aside");
  panel.id = "rsi-session-panel";
  toggleButton.setAttribute("aria-controls", panel.id);
  panel.className = "rsi-session-panel";
  panel.dataset.sessionPanel = "true";
  panel.tabIndex = -1;
  panel.hidden = true;

  let sandboxMode: SandboxMode = "";

  const inspectSubagent = onInspectSubagent && ((agent: Subagent) => {
    onInspectSubagent(agent);
    dismissOverlay();
  });
  let sharedTasks: ReturnType<typeof createSharedTasks> | undefined;
  let teamSession: string | undefined;
  let board: TeamSummary | undefined;
  function showSharedTasks() {
    if (!hasNativeBody()) return;
    if (!board?.enabled || !board.total || teamSession !== lastData.sessionId) {
      if (sharedTasks?.element.contains(doc.activeElement)) focusOnRemoval();
      sharedTasks?.clear();
      return;
    }
    sharedTasks ??= createSharedTasks(doc, options.readTeamTasks, foldGroups, inspectSubagent);
    sharedTasks.update(teamSession, board, lastData.details?.subagents);
    ordered.append(sharedTasks.element, t("team.shared"));
  }
  let activity: ReturnType<typeof createSessionActivity> | undefined;
  const releaseActivity = () => {
    if (activity?.element.contains(doc.activeElement)) focusOnRemoval();
    activity?.clear();
    activity?.element.remove();
    activity = undefined;
  };

  const focusOnRemoval = () => toggleButton.focus({preventScroll:true});
  function sectionHeading(section: HTMLElement, id: string, visible = true, onToggle?: () => void) {
    section.dataset.panelSection = id;
    const {head, title} = panelHeading(section, id, onToggle);
    section.append(head);
    const actions = options.panelSlots?.["conversation.session.panel.section.actions"]
      ?.mountOutlet(doc.createElement("div"), {entryKey:id, visible, focusOnRemoval});
    if (actions) head.append(actions.element);
    return {title, actions};
  }

  const sections = doc.createElement("div");
  const ordered = createPanelSections(sections, storage, foldGroups);
  let jobs: JobGroup | undefined;
  function foldGroups() {
    const groups = [];
    for (const section of sections.children) {
      if (section.hasAttribute("data-section-collapsed")) continue;
      if (section === jobs?.region) {
        groups.push(jobs);
      } else if (section === sharedTasks?.element && board) {
        let active = 0;
        for (const task of board.tasks) if (task.status !== "completed") active++;
        groups.push({total:board.tasks.length, active, fold:sharedTasks.fold});
      } else if (section === activity?.element && lastData.sessionId) {
        const branches = lastData.details?.subagents?.byParent;
        const roots = branches?.get(lastData.sessionId);
        if (!roots) continue;
        let active = 0;
        for (const root of roots) if (root.status !== "idle" || branches?.has(root.sessionId)) active++;
        groups.push({total:roots.length, active, fold:activity.fold});
      }
    }
    foldPanelGroups(groups);
  }
  type Owner = {presentation: "docked" | "overlay"};
  const {slots} = options;
  const list = {tag:"div", focusOnRemoval} as const;
  function props({presentation}: Owner) {
    return (isActionValid: () => boolean) => ({
      presentation,
      dismissOverlay: () => { if (isActionValid()) dismissOverlay(); },
    });
  }
  const showSections = slotList<Owner>(sections, slots, "conversation.session.panel.section", (item, host, owner) => {
    const {title, actions} = sectionHeading(host, item.id);
    ordered.extension(host, item);
    title.textContent = item.title ?? "";
    const body = doc.createElement("div");
    body.className = "rsi-panel-section-body";
    host.append(body);
    const unmount = slots.mountContribution(item, body, `section:${item.pluginId}:${item.id}`, props(owner));
    return () => { actions?.dispose(); unmount(); };
  }, {...list, arrangeWithSiblings:ordered.arrangeWithSiblings});

  let native: ReturnType<typeof createEnvironment> | undefined;

  function createEnvironment() {
    const foldButtons: HTMLButtonElement[] = [];
    const sandboxVal = doc.createElement("span");
    sandboxVal.className = "rsi-session-panel-val";
    function renderSandbox() {
      sandboxVal.dataset.sessionSandbox = sandboxMode || "default";
      sandboxVal.textContent = t(sandboxLabels[sandboxMode]);
    }

    const environment = doc.createElement("section");
    const heading = sectionHeading(environment, "environment", false, closeDetails);
    const envBody = doc.createElement("div");
    envBody.className = "rsi-panel-section-body rsi-panel-env-body";
    const rows = doc.createElement("div");
    const showRows = slotList<Owner>(rows, slots, "conversation.session.panel.environment.row",
      (item, host, owner) => slots.mountContribution(item, host, `environment:${item.pluginId}:${item.id}`, props(owner)), list);

    const identity = doc.createElement("div");
    identity.className = "rsi-session-environment";
    const project = doc.createElement("button");
    project.type = "button";
    project.dataset.action = "edit-workspace";
    project.append(icon(doc, "settings"));
    const projectRow = doc.createElement("span");
    projectRow.className = "rsi-session-folder";
    const projectName = doc.createElement("bdi");
    projectRow.append(icon(doc, "cube"), projectName);
    project.onclick = () => {
      if (lastData.workspace) options.editWorkspace(lastData.workspace);
    };
    const folder = doc.createElement("button");
    folder.type = "button";
    folder.dataset.action = "session-details";
    const folderRow = doc.createElement("span");
    folderRow.className = "rsi-session-folder";
    folder.setAttribute("aria-expanded", "false");
    const folderIcon = icon(doc, "folder");
    const folderChevron = icon(doc, "chevron-down");
    folder.append(folderRow);
    identity.append(folder);
    folder.onclick = toggleDetails;
    const extras = doc.createElement("div");
    extras.className = "rsi-session-folders";
    const paths = doc.createElement("ul");
    paths.className = "rsi-session-paths";
    const details = doc.createElement("div");
    details.className = "rsi-session-details";
    details.hidden = true;
    const info = doc.createElement("div");
    info.className = "rsi-session-info";
    const usage = doc.createElement("section");
    usage.className = "rsi-session-panel-section";
    usage.dataset.panelSection = "usage";
    envBody.append(identity, extras, details, rows);
    environment.append(envBody);

    const mcpLine = doc.createElement("p");
    mcpLine.className = "rsi-session-panel-note";
    mcpLine.dataset.mcpSummary = "true";
    let mcpRead: AbortController | undefined;
    let mcp: McpSummary | null | undefined;

    function renderMcp() {
      mcpLine.textContent = mcp === undefined ? "" : mcp === null ? t("sessionPanel.mcpUnavailable")
        : mcp.total === 0 ? t("sessionPanel.mcpNone") : t("sessionPanel.mcpReady", mcp);
    }

    async function refreshTools() {
      if (details.hidden || !options.readMcpSummary) return;
      mcpRead?.abort();
      const read = mcpRead = new AbortController();
      const summary = await options.readMcpSummary(read.signal);
      if (read.signal.aborted) return;
      mcpRead = undefined;
      mcp = summary;
      renderMcp();
    }

    function closeDetails() {
      if (details.hidden) return;
      mcpRead?.abort();
      mcpRead = undefined;
      mcp = undefined;
      folder.setAttribute("aria-expanded", "false");
      details.hidden = true;
      extras.hidden = false;
      paths.replaceChildren();
      details.replaceChildren();
      info.replaceChildren();
      usage.replaceChildren();
      foldButtons.length = 0;
    }

    function toggleDetails() {
      if (!details.hidden) return closeDetails();
      if (!hasNativeBody()) return;
      details.hidden = false;
      options.onDetailsOpen?.();
      folder.setAttribute("aria-expanded", "true");
      extras.hidden = true;
      showPaths();
      renderDetails();
      renderFoldControls();
      void refreshTools();
    }

    function renderUsage() {
      const tokens = lastData.telemetry?.tokens;
      usage.hidden = !tokens;
      usage.replaceChildren();
      if (!tokens) return;
      const title = doc.createElement("h3");
      title.textContent = t("stats.sessionUsage");
      usage.append(title);
      const pairs = [
        [t("sessionPanel.tokensInput"), tokens.input_tokens],
        [t("sessionPanel.tokensOutput"), tokens.output_tokens],
        [t("sessionPanel.tokensReasoning"), tokens.reasoning_tokens],
        [t("stats.cacheRead"), tokens.cache_read_tokens],
      ] as const;
      for (const [label, count] of pairs) {
        if (count == null) continue;
        const row = doc.createElement("div");
        row.className = "rsi-session-panel-row";
        const key = doc.createElement("span");
        key.className = "rsi-session-panel-key";
        key.textContent = label;
        const value = doc.createElement("span");
        value.className = "rsi-session-panel-val";
        value.textContent = formatGroupedCount(count);
        row.append(key, value);
        usage.append(row);
      }
    }

    function folderLabel(path: string, target?: string) {
      const label = directoryLabel(path);
      const row = doc.createElement("span");
      row.className = target ? "rsi-session-folder-path remote" : "rsi-session-folder-path";
      const name = doc.createElement("bdi");
      name.className = "rsi-session-folder-name";
      name.textContent = label.name;
      const origin = doc.createElement("span");
      origin.className = "rsi-session-folder-parent";
      origin.dir = target ? "ltr" : "rtl";
      const parent = doc.createElement("bdi");
      parent.dir = "ltr";
      parent.textContent = target ?? label.parent;
      origin.hidden = !parent.textContent;
      origin.append(parent);
      row.append(name, origin);
      return row;
    }

    function showPaths() {
      const {cwd, location, workspace} = lastData;
      paths.replaceChildren();
      if (!cwd || !location) return;
      paths.setAttribute("aria-label", t("workspace.folders"));
      const folders = workspace?.extraPaths.length ? [cwd, ...workspace.extraPaths] : [cwd];
      for (const path of folders) {
        const row = doc.createElement("li");
        const text = doc.createElement("span");
        text.dir = "ltr";
        text.textContent = path;
        row.append(text, copyButton(doc, "path", () => path, options.copyText));
        paths.append(row);
      }
      if (location.kind !== "local") return;
      const first = paths.firstChild;
      void options.resolveFolderReveal().then(reveal => {
        if (!reveal || paths.firstChild !== first) return;
        folders.forEach((path, index) => {
          const button = doc.createElement("button");
          button.type = "button";
          button.dataset.action = "reveal-path";
          button.className = "rsi-btn-ghost";
          button.title = t("openIn.reveal");
          button.setAttribute("aria-label", button.title + " · " + path);
          button.append(icon(doc, "folder"));
          button.onclick = () => reveal(path);
          paths.children[index]!.append(button);
        });
      });
    }

    function renderEnvironment(previous?: SessionPanelViewData) {
      const {cwd, location} = lastData;
      const workspace = cwd && location ? lastData.workspace : undefined;
      const extraPaths = workspace?.extraPaths;
      const prior = previous?.cwd && previous.location ? previous.workspace : undefined;
      const samePaths = previous && cwd === previous.cwd && (extraPaths === prior?.extraPaths ||
        (extraPaths && extraPaths.length === prior?.extraPaths.length &&
          extraPaths.every((path, index) => path === prior.extraPaths[index])));
      if (samePaths && workspace?.path === prior?.path &&
          workspace?.name === prior?.name && workspace?.sshName === prior?.sshName) return;
      if (!samePaths) {
        extras.replaceChildren();
        extraPaths?.forEach((path, index) => {
          const child = doc.createElement("div");
          child.className = "rsi-session-folder child" + (index === extraPaths.length - 1 ? " last" : "");
          child.title = path;
          child.append(icon(doc, "folder"), folderLabel(path));
          extras.append(child);
        });
        if (!details.hidden) {
          if (paths.contains(doc.activeElement)) folder.focus({preventScroll:true});
          showPaths();
        }
      }
      heading.title.textContent = t("sessionPanel.environment");
      if (workspace) {
        const label = displayWorkspaceName(workspace);
        projectName.textContent = label;
        project.title = t("workspace.edit");
        project.setAttribute("aria-label", project.title + " " + label);
        if (!project.parentNode) {
          folder.insertBefore(projectRow, folderRow);
          identity.append(project);
        }
      } else {
        project.remove();
        projectRow.remove();
      }
      if (cwd && location) {
        const ssh = location.kind === "ssh"
          ? t("sessionPanel.targetSsh", {target:workspace?.sshName ?? location.target}) : undefined;
        folderRow.replaceChildren(folderIcon, folderLabel(cwd, ssh), folderChevron);
        folder.title = t("sessionPanel.workingFolder") + " · " + cwd;
        folder.setAttribute("aria-label", (workspace ? projectName.textContent + " · " : "") + t("sessionPanel.details", {folder:cwd}) +
          (ssh ? " · " + ssh : ""));
      } else {
        folder.title = t("sessionPanel.itemDetails");
        folderRow.replaceChildren(folder.title, folderChevron);
        folder.removeAttribute("aria-label");
      }
    }

    function renderDetails() {
      info.replaceChildren();

      const {location} = lastData;
      if (location) {
        const targetRow = doc.createElement("div");
        targetRow.className = "rsi-session-panel-row";
        const targetLabel = doc.createElement("span");
        targetLabel.className = "rsi-session-panel-key";
        targetLabel.textContent = t("sessionPanel.target");
        const targetVal = doc.createElement("span");
        targetVal.className = "rsi-session-panel-val";
        targetVal.dataset.sessionTarget = location.kind;
        targetVal.textContent = location.kind === "ssh"
          ? t("sessionPanel.targetSsh", {target:location.target})
          : t("sessionPanel.targetLocal");
        targetRow.append(targetLabel, targetVal);
        info.append(targetRow);
      }

      const sandboxRow = doc.createElement("div");
      sandboxRow.className = "rsi-session-panel-row";
      const sandboxLabel = doc.createElement("span");
      sandboxLabel.className = "rsi-session-panel-key";
      sandboxLabel.textContent = t("sessionPanel.sandbox");
      renderSandbox();
      sandboxRow.append(sandboxLabel, sandboxVal);

      info.append(sandboxRow);

      const ctxSection = doc.createElement("section");
      ctxSection.className = "rsi-session-panel-section";
      ctxSection.dataset.panelSection = "context";
      const ctxTitle = doc.createElement("h3");
      ctxTitle.textContent = t("sessionPanel.context");
      ctxSection.append(ctxTitle);

      const context = lastData.telemetry?.context;
      if (context) {
        const occupancy = contextReading(context);
        const meterRow = doc.createElement("div");
        meterRow.className = "rsi-context-meter-summary";
        meterRow.dataset.contextPercent = occupancy.label;
        meterRow.textContent = occupancy.counts + " (" + occupancy.label + "%)";
        ctxSection.append(meterRow);

        const bar = doc.createElement("div");
        bar.className = "rsi-context-bar";
        const fill = doc.createElement("span");
        fill.className = "rsi-context-bar-fill";
        fill.style.width = `${occupancy.percent}%`;
        bar.append(fill);
        ctxSection.append(bar);
      } else {
        const empty = doc.createElement("p");
        empty.className = "rsi-muted-note";
        empty.textContent = t(lastData.telemetry?.incomplete ? "stats.incomplete" : "sessionPanel.contextEmpty");
        ctxSection.append(empty);
      }
      renderUsage();
      info.append(ctxSection, usage);

      const toolsSection = doc.createElement("section");
      toolsSection.className = "rsi-session-panel-section";
      toolsSection.dataset.panelSection = "tools";
      const toolsTitle = doc.createElement("h3");
      toolsTitle.textContent = t("sessionPanel.toolsMcp");
      toolsSection.append(toolsTitle);

      const toolsLine = doc.createElement("p");
      toolsLine.className = "rsi-session-panel-note";
      toolsLine.textContent = lastData.workspacePluginCount > 0
        ? `${t("sessionPanel.toolsActive")} · ${t("sessionPanel.pluginsCount", { count: lastData.workspacePluginCount })}`
        : t("sessionPanel.toolsActive");
      toolsSection.append(toolsLine, mcpLine);
      info.append(toolsSection);
      renderMcp();
    }

    function renderFoldControls() {
      foldButtons.length = 0;
      const foldSection = doc.createElement("section");
      foldSection.className = "rsi-session-panel-section";
      foldSection.dataset.panelSection = "work-details";
      const foldTitle = doc.createElement("h3");
      foldTitle.textContent = t("sessionPanel.workDetails");
      const foldGroup = doc.createElement("div");
      foldGroup.className = "rsi-fold-mode-group";
      foldGroup.dataset.role = "transcript-fold-switcher";
      foldGroup.setAttribute("role", "group");
      foldGroup.setAttribute("aria-label", foldTitle.textContent);
      for (const [mode, labelKey] of TRANSCRIPT_VIEWS) {
        const btn = doc.createElement("button");
        btn.type = "button";
        btn.className = "rsi-fold-mode-btn";
        btn.dataset.foldMode = mode;
        btn.textContent = t(labelKey);
        btn.addEventListener("click", () => onSelectFoldMode(mode));
        foldButtons.push(btn);
        foldGroup.append(btn);
      }
      foldSection.append(foldTitle, foldGroup);
      details.replaceChildren(paths, info, foldSection);
      selectFold(lastData.foldMode);
    }

    function selectFold(mode: TranscriptViewMode) {
      for (const btn of foldButtons) {
        const isSelected = btn.dataset.foldMode === mode;
        btn.classList.toggle("is-active", isSelected);
        btn.setAttribute("aria-pressed", String(isSelected));
      }
    }

    return {
      element: environment,
      refreshTools,
      detailsVisible: () => !details.hidden,
      renderSandbox,
      selectFold,
      show(owner: Owner) {
        heading.actions?.show(true);
        showRows(owner);
        renderEnvironment();
      },
      hide() {
        closeDetails();
        heading.actions?.show(false);
        showRows(undefined);
      },
      update(previous: SessionPanelViewData, changedLocale: boolean) {
        const {location, telemetry} = lastData;
        const targetChanged = previous.location?.kind !== location?.kind ||
          (previous.location?.kind === "ssh" && location?.kind === "ssh" && previous.location.target !== location.target);
        if (changedLocale || targetChanged) renderEnvironment();
        else if (previous.cwd !== lastData.cwd || previous.workspace !== lastData.workspace) renderEnvironment(previous);
        if (details.hidden) return;
        if (changedLocale || targetChanged || previous.telemetry?.context?.used !== telemetry?.context?.used ||
            previous.telemetry?.context?.window !== telemetry?.context?.window ||
            previous.telemetry?.incomplete !== telemetry?.incomplete ||
            previous.workspacePluginCount !== lastData.workspacePluginCount) renderDetails();
        else if (previous.telemetry?.tokens !== telemetry?.tokens) renderUsage();
        if (changedLocale) renderFoldControls();
        else if (previous.foldMode !== lastData.foldMode) selectFold(lastData.foldMode);
      },
      dispose() {
        heading.actions?.dispose();
        folder.onclick = project.onclick = null;
      },
    };
  }

  const hasNativeBody = () => layoutMode !== "closed" && native?.element.parentNode === panel;

  function releaseBody() {
    native!.hide();
    releaseActivity();
    sharedTasks?.clear();
    showSections(undefined);
    ordered.clear();
    panel.replaceChildren();
    onVisibilityChange?.(false);
  }

  function mountBody() {
    if (layoutMode === "closed") return;
    native ??= createEnvironment();
    panel.replaceChildren(native.element, sections);
    const owner = {presentation:layoutMode};
    native.show(owner);
    showSections(owner);
    updateIndicators();
    renderActivities();
    onVisibilityChange?.(true);
    return releaseBody;
  }

  const aside = options.panelSlots?.["conversation.chat.aside"]?.mountOutlet(panel, {
    visible:false, mountFallback:mountBody, focusOnRemoval,
  });

  function applyLayout(previousSession = lastData.sessionId, overlay = layoutMode === "overlay") {
    const previousMode = layoutMode;
    const changedSession = previousSession !== lastData.sessionId;
    const canShow = lastData.sessionId !== null && lastData.viewMode === "chat";
    layoutMode = "closed";
    if (canShow) {
      if (fits && (pinned ??= readPinned())) layoutMode = "docked";
      else if (!fits && overlay && !changedSession) layoutMode = "overlay";
    }
    if (layoutMode !== previousMode) {
      toggleButton.dataset.mode = layoutMode;
      if (layoutMode === "overlay") doc.addEventListener("pointerdown", onPointerDown);
      else if (previousMode === "overlay") doc.removeEventListener("pointerdown", onPointerDown);
    }
    const effectiveOpen = layoutMode !== "closed";
    toggleButton.hidden = lastData.sessionId === null;
    toggleButton.disabled = !canShow;
    toggleButton.setAttribute("aria-expanded", String(effectiveOpen));
    if (!effectiveOpen && canShow && panel.contains(doc.activeElement)) toggleButton.focus({preventScroll:true});
    const toggleLabel = !canShow
      ? t("sessionPanel.unavailable")
      : effectiveOpen
        ? t("sessionPanel.hide")
        : t("sessionPanel.show");
    toggleButton.setAttribute("aria-label", toggleLabel);
    toggleButton.title = toggleLabel;
    panel.hidden = !effectiveOpen;
    panel.dataset.mode = layoutMode;
    panel.setAttribute("aria-label", t("sessionPanel.title"));
    if ((previousMode === "docked") !== (layoutMode === "docked")) {
      onEndInsetChange?.(layoutMode === "docked" ? SESSION_PANEL_DOCK_RESERVE : 0);
    }
    if (layoutMode === previousMode && !changedSession) return false;
    if (aside) {
      if (layoutMode === "closed") aside.show(false);
      else aside.show(true, props({presentation:layoutMode}));
    } else {
      if (native?.element.parentNode === panel) releaseBody();
      if (effectiveOpen) mountBody();
    }
    if (!hasNativeBody()) updateIndicators();
    return true;
  }

  function updateIndicators() {
    const activeTurns = lastData.waitingForInput ? 0 : (lastData.activeSessionRunning ? 1 : lastData.details?.runningTurns ?? 0);
    const subagents = lastData.sessionId && lastData.viewMode === "chat"
      ? Math.max(lastData.runningSubagents ?? 0, lastData.details?.subagents?.activeCount ?? 0) : 0;
    const summarized = layoutMode === "closed" && lastData.viewMode === "chat";
    activityIcon?.show(summarized && subagents > 0);
    const agents = subagents ? t("sessionPanel.subagents") + " · " + subagents : null;
    const description = activeTurns
      ? t("sessionPanel.activeTurns") + (agents ? " · " + agents : "") : agents;
    if (toggleButton.getAttribute("aria-description") !== description) {
      if (description) toggleButton.setAttribute("aria-description", description);
      else toggleButton.removeAttribute("aria-description");
    }
    const totalActive = activeTurns + subagents;
    showGlyph(!summarized || !totalActive ? listIcon : subagents ? customIcon ?? agentIcon : turnIcon);
    const title = !summarized ? "" : subagents && !activeTurns ? t("sessionPanel.subagents")
      : activeTurns && !subagents ? t("sessionPanel.activeTurns") : "";
    if (source.textContent !== title) source.textContent = title;
    const badge = totalActive && summarized ? String(totalActive) : "";
    if (toggleBadge.textContent !== badge) {
      toggleBadge.textContent = badge;
      toggleBadge.hidden = !badge;
    }
  }

  function renderActivities() {
    const {sessionId} = lastData;
    const agents = lastData.details?.subagents;
    if (sessionId && agents?.byParent.has(sessionId)) {
      if (!activity) {
        activity = createSessionActivity(doc, slots, options.panelSlots ?? {}, options.onSelectSubagent, dismissOverlay, foldGroups, inspectSubagent);
        ordered.append(activity.element, t("sessionPanel.subagents"));
      }
      activity.update(sessionId, agents);
    } else {
      releaseActivity();
    }
    showSharedTasks();
    foldGroups();
  }

  function setFoldMode(mode: TranscriptViewMode): void {
    if (lastData.foldMode === mode) return;
    lastData = { ...lastData, foldMode: mode };
    native?.selectFold(mode);
  }

  function setOpen(next: boolean): void {
    if (fits) {
      pinned = next;
      try {
        if (pinned) storage?.removeItem(SESSION_PANEL_PINNED_KEY);
        else storage?.setItem(SESSION_PANEL_PINNED_KEY, "0");
      } catch {
        // Keep the live preference when storage is unavailable.
      }
    }
    applyLayout(lastData.sessionId, next);
  }

  toggleButton.addEventListener("click", event => {
    setOpen(layoutMode === "closed");
    if (layoutMode === "overlay" && event.detail === 0 && doc.activeElement === toggleButton) {
      panel.focus({preventScroll:true});
    }
  });

  function dismissOverlay() {
    if (layoutMode === "overlay") setOpen(false);
  }

  function onPointerDown(event: PointerEvent) {
    const target = event.target as Element;
    if (panel.contains(target) || toggleButton.contains(target) ||
        target.closest?.('[data-context-meter], [role="menu"], :popover-open, dialog[open]')) return;
    setOpen(false);
  }

  return {
    toggleButton,
    panel,
    dismissOverlay,
    refreshTools: () => native?.refreshTools(),
    getLayoutMode: () => layoutMode,
    releaseSession() {
      if (aside) aside.show(false);
      else if (native?.element.parentNode === panel) releaseBody();
      native?.dispose();
      native = undefined;
      activityIcon?.show(false);
    },
    hasNativeBody,
    detailsVisible: () => native?.detailsVisible() ?? false,
    setFoldMode,
    setSandbox(mode) {
      if (mode === sandboxMode) return;
      sandboxMode = mode;
      if (native?.detailsVisible()) native.renderSandbox();
    },
    showJobs(next) {
      if (!next && !jobs) return;
      jobs = next;
      if (next && next.region.parentNode !== sections) {
        next.region.dataset.panelSection = "background-jobs";
        ordered.append(next.region, t("tasks.jobs"));
      }
      foldGroups();
    },
    setTeam(target, next) {
      if (teamSession === target && board === next) return;
      teamSession = target;
      board = next;
      showSharedTasks();
      if (hasNativeBody()) foldGroups();
    },
    resize(viewportWidth, readingWidth) {
      const room = hasDockRoom(viewportWidth, readingWidth);
      if (room === fits) return;
      fits = room;
      applyLayout();
    },
    update(data) {
      const previous = lastData;
      const nextLocale = localeStore.getSnapshot();
      const changedLocale = locale !== nextLocale;
      locale = nextLocale;
      lastData = data;
      const viewChanged = changedLocale || previous.sessionId !== data.sessionId || previous.viewMode !== data.viewMode;
      if (viewChanged && applyLayout(previous.sessionId)) return;
      if (viewChanged || previous.activeSessionRunning !== data.activeSessionRunning ||
          previous.runningSubagents !== data.runningSubagents || previous.waitingForInput !== data.waitingForInput ||
          previous.details !== data.details) updateIndicators();
      if (!hasNativeBody()) return;
      native!.update(previous, changedLocale);
      if (viewChanged || previous.details?.subagents !== data.details?.subagents) renderActivities();
    },
    dispose() {
      doc.removeEventListener("pointerdown", onPointerDown);
      onEndInsetChange?.(0);
      activityIcon?.dispose();
      if (aside) aside.dispose();
      else if (native?.element.parentNode === panel) releaseBody();
      native?.dispose();
      panel.remove();
      toggleButton.remove();
    },
  };
}
