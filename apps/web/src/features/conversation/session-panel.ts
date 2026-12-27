import type { SessionMetrics } from "../../models/usage.ts";
import type { TeamSummary, SessionPanelDetails, McpSummary, Subagent } from "../../models/session-observations.ts";
import { foldPanelGroups } from "./panel-activity.ts";
import { createPanelSections } from "./section-order.ts";
import { createSharedTasks } from "./shared-tasks.ts";
import { createSessionActivity, type ActivitySlots } from "./session-activity.ts";
import { localeStore, sandboxLabels, t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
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
  waitingForInput?: boolean;
  foldMode: TranscriptViewMode;
  telemetry: SessionMetrics | null;
  details?: SessionPanelDetails;
}

export function formatTokenCount(value: number): string {
  if (!Number.isFinite(value) || value < 0) return "0";
  const rounded = Math.round(value);
  if (rounded < 1_000) return String(rounded);
  if (rounded < 100_000) return `${(rounded / 1_000).toFixed(1).replace(/\.0$/, "")}K`;
  if (rounded < 1_000_000) return `${Math.round(rounded / 1_000)}K`;
  if (rounded < 100_000_000) return `${(rounded / 1_000_000).toFixed(1).replace(/\.0$/, "")}M`;
  return `${Math.round(rounded / 1_000_000)}M`;
}

function formatGroupedCount(value: number): string {
  if (!Number.isFinite(value)) return String(value);
  const rounded = Math.trunc(value);
  const neg = rounded < 0;
  const digits = String(Math.abs(rounded));
  if (digits.length <= 3) return neg ? "-" + digits : digits;
  const grouped = digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  return neg ? "-" + grouped : grouped;
}

function contextReading({used, window}: NonNullable<SessionMetrics["context"]>, _locale: string) {
  const percent = Math.min(100, used / window * 100);
  const rounded = Math.round(percent);
  const label = rounded === 0 && used > 0 ? "<1" : rounded === 100 && used < window ? ">99" : String(rounded);
  const counts = formatGroupedCount(used) + " / " + formatGroupedCount(window);
  return {percent, label, counts};
}

function hasDockRoom(stageWidth: number, readingWidth: number): boolean {
  return stageWidth >= readingWidth + SESSION_PANEL_DOCK_RESERVE + SESSION_PANEL_START_CLEARANCE;
}

function createContextRingSvg(doc: Document, percent: number): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = doc.createElementNS(ns, "svg");
  svg.setAttribute("viewBox", "0 0 14 14");
  svg.setAttribute("width", "14");
  svg.setAttribute("height", "14");
  svg.setAttribute("aria-hidden", "true");
  svg.setAttribute("class", "rsi-context-ring");

  const radius = 5.5;
  const circumference = 2 * Math.PI * radius;
  const track = doc.createElementNS(ns, "circle");
  track.setAttribute("cx", "7");
  track.setAttribute("cy", "7");
  track.setAttribute("r", String(radius));
  track.setAttribute("fill", "none");
  track.setAttribute("stroke", "currentColor");
  track.setAttribute("stroke-opacity", "0.2");
  track.setAttribute("stroke-width", "2");

  const arc = doc.createElementNS(ns, "circle");
  arc.setAttribute("cx", "7");
  arc.setAttribute("cy", "7");
  arc.setAttribute("r", String(radius));
  arc.setAttribute("fill", "none");
  arc.setAttribute("stroke", "currentColor");
  arc.setAttribute("stroke-width", "2");
  arc.setAttribute("stroke-linecap", "round");
  arc.setAttribute("transform", "rotate(-90 7 7)");
  const filled = (circumference * percent) / 100;
  arc.setAttribute("stroke-dasharray", `${filled.toFixed(2)} ${circumference.toFixed(2)}`);

  svg.append(track, arc);
  return svg;
}

function defaultStorage(): SessionPanelStorage | null {
  try {
    return typeof globalThis.localStorage !== "undefined" ? globalThis.localStorage : null;
  } catch {
    return null;
  }
}

export interface SessionPanelController {
  readonly toggleButton: HTMLButtonElement;
  readonly panel: HTMLElement;
  readonly contextMeterPill: HTMLButtonElement;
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
  resize(stageWidth: number, readingWidth: number): void;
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
  const { doc, onSelectFoldMode, onEndInsetChange, onVisibilityChange } = options;
  const storage = options.storage === undefined ? defaultStorage() : options.storage;

  let pinned = true;
  try {
    pinned = storage?.getItem(SESSION_PANEL_PINNED_KEY) !== "0";
  } catch {
    // Restricted storage uses the default dock preference.
  }
  let layoutMode: "closed" | "docked" | "overlay" = "closed";
  let fits = false;
  const foldButtons: HTMLButtonElement[] = [];
  let occupancy: ReturnType<typeof contextReading> | undefined;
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
  panel.hidden = true;

  const sandboxVal = doc.createElement("span");
  sandboxVal.className = "rsi-session-panel-val";
  sandboxVal.dataset.sessionSandbox = "default";
  let sandboxMode: SandboxMode = "";

  let sharedTasks: ReturnType<typeof createSharedTasks> | undefined;
  let teamSession: string | undefined;
  let board: TeamSummary | undefined;
  function showSharedTasks() {
    if (!hasNativeBody()) return;
    if (!board?.enabled || !board.total || teamSession !== lastData.sessionId) {
      sharedTasks?.clear();
      return;
    }
    sharedTasks ??= createSharedTasks(doc, options.readTeamTasks, options.onInspectSubagent);
    sharedTasks.update(teamSession, board, lastData.details?.subagents);
    ordered.append(sharedTasks.element, t("team.shared"));
  }
  let activity: ReturnType<typeof createSessionActivity> | undefined;
  const releaseActivity = () => {
    activity?.clear();
    activity?.element.remove();
    activity = undefined;
  };
  const contextMeterPill = doc.createElement("button");
  contextMeterPill.type = "button";
  contextMeterPill.className = "rsi-context-meter-pill";
  contextMeterPill.dataset.contextMeter = "true";
  contextMeterPill.hidden = true;
  contextMeterPill.setAttribute("aria-expanded", "false");

  const focusOnRemoval = () => toggleButton.focus({preventScroll:true});
  function sectionHeading(section: HTMLElement, id: string, visible = true) {
    section.dataset.panelSection = id;
    const head = doc.createElement("div");
    head.className = "rsi-panel-heading";
    const headingEl = doc.createElement("h2");
    headingEl.className = "rsi-session-panel-head";
    const collapseBtn = doc.createElement("button");
    collapseBtn.type = "button";
    collapseBtn.className = "rsi-panel-head-toggle";
    collapseBtn.dataset.sectionCollapse = id;
    collapseBtn.setAttribute("aria-expanded", "true");
    const title = doc.createElement("span");
    title.className = "rsi-panel-head-title";
    const foldIcon = doc.createElement("span");
    foldIcon.className = "rsi-panel-head-chevron";
    foldIcon.setAttribute("aria-hidden", "true");
    foldIcon.append(icon(doc, "chevron-down"));
    collapseBtn.append(title, foldIcon);
    headingEl.append(collapseBtn);
    collapseBtn.onclick = () => {
      const nextCollapsed = !section.hasAttribute("data-section-collapsed");
      section.toggleAttribute("data-section-collapsed", nextCollapsed);
      collapseBtn.setAttribute("aria-expanded", String(!nextCollapsed));
      foldIcon.replaceChildren(icon(doc, nextCollapsed ? "chevron-right" : "chevron-down"));
    };
    head.append(headingEl);
    section.append(head);
    const actions = options.panelSlots?.["conversation.session.panel.section.actions"]
      ?.mountOutlet(doc.createElement("div"), {entryKey:id, visible, focusOnRemoval});
    if (actions) head.append(actions.element);
    return {title, actions};
  }

  const environment = doc.createElement("section");
  const heading = sectionHeading(environment, "environment", false);
  const envBody = doc.createElement("div");
  envBody.className = "rsi-panel-section-body rsi-panel-env-body";
  const rows = doc.createElement("div");
  const sections = doc.createElement("div");
  const ordered = createPanelSections(sections, storage, foldGroups);
  let jobs: JobGroup | undefined;
  function foldGroups() {
    const groups = [];
    for (const section of sections.children) {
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
  const showRows = slotList<Owner>(rows, slots, "conversation.session.panel.environment.row",
    (item, host, owner) => slots.mountContribution(item, host, `environment:${item.pluginId}:${item.id}`, props(owner)), list);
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
  const folderPath = doc.createElement("span");
  folderPath.className = "rsi-session-folder-path";
  const name = doc.createElement("span");
  name.className = "rsi-session-folder-name";
  const origin = doc.createElement("span");
  origin.className = "rsi-session-folder-parent";
  const locationLabel = doc.createElement("bdi");
  locationLabel.dir = "ltr";
  origin.append(locationLabel);
  folderPath.append(name, origin);
  folderRow.append(icon(doc, "folder"), folderPath, icon(doc, "chevron-down"));
  folder.append(folderRow);
  identity.append(folder);
  folder.addEventListener("click", toggleDetails);
  const extras = doc.createElement("div");
  extras.className = "rsi-session-folders";
  let renderedExtras: readonly string[] | undefined;
  const details = doc.createElement("div");
  details.className = "rsi-session-details";
  details.hidden = true;
  const info = doc.createElement("div");
  info.className = "rsi-session-info";
  const usage = doc.createElement("section");
  usage.className = "rsi-session-panel-section";
  usage.dataset.panelSection = "usage";
  envBody.append(extras, details, rows);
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
    contextMeterPill.setAttribute("aria-expanded", "false");
    details.hidden = true;
    details.replaceChildren();
    info.replaceChildren();
    usage.replaceChildren();
    foldButtons.length = 0;
  }

  function toggleDetails() {
    if (!details.hidden) return closeDetails();
    if (layoutMode === "closed") setOpen(true);
    if (!hasNativeBody()) return;
    details.hidden = false;
    options.onDetailsOpen?.();
    folder.setAttribute("aria-expanded", "true");
    contextMeterPill.setAttribute("aria-expanded", "true");
    renderDetails();
    renderFoldControls();
    void refreshTools();
  }

  let suspendedNativeBody = false;
  const hasNativeBody = () => layoutMode !== "closed" && environment.parentNode === panel;
  const hasPanelSlotContributions = () =>
    slots.contributionsFor("conversation.chat.aside").length > 0 ||
    slots.contributionsFor("conversation.session.panel.environment.row").length > 0 ||
    slots.contributionsFor("conversation.session.panel.section").length > 0 ||
    slots.contributionsFor("conversation.session.panel.section.actions").length > 0 ||
    slots.contributionsFor("conversation.session.panel.activity.icon").length > 0 ||
    slots.contributionsFor("conversation.session.panel.activity.item.status").length > 0 ||
    slots.contributionsFor("conversation.session.panel.activity.item.actions").length > 0 ||
    slots.contributionsFor("conversation.session.panel.activity.item.details").length > 0 ||
    slots.contributionsFor("conversation.session.panel.activity.item.content").length > 0;

  function syncMeter() {
    contextMeterPill.hidden = lastData.sessionId === null || lastData.viewMode !== "chat" || !occupancy ||
      (layoutMode !== "closed" && !hasNativeBody());
  }

  function releaseBody() {
    closeDetails();
    releaseActivity();
    sharedTasks?.clear();
    heading.actions?.show(false);
    showRows(undefined);
    showSections(undefined);
    ordered.clear();
    panel.replaceChildren();
    onVisibilityChange?.(false);
  }

  function mountBody() {
    if (layoutMode === "closed") return;
    panel.replaceChildren(environment, sections);
    const owner = {presentation:layoutMode};
    heading.actions?.show(true);
    showRows(owner);
    showSections(owner);
    renderPanelBody();
    onVisibilityChange?.(true);
    return releaseBody;
  }

  const aside = options.panelSlots?.["conversation.chat.aside"]?.mountOutlet(panel, {
    visible:false, mountFallback:mountBody, focusOnRemoval, onSelection:syncMeter,
  });

  function applyLayout(previousSession = lastData.sessionId, overlay = layoutMode === "overlay") {
    const previousMode = layoutMode;
    const changedSession = previousSession !== lastData.sessionId;
    const canShow = lastData.sessionId !== null && lastData.viewMode === "chat";
    layoutMode = "closed";
    if (canShow) {
      if (fits && pinned) layoutMode = "docked";
      else if (!fits && overlay && !changedSession) layoutMode = "overlay";
    }
    if (layoutMode !== previousMode) {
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
    const canSuspendNative =
      !changedSession &&
      lastData.sessionId !== null &&
      !hasPanelSlotContributions();
    if (
      layoutMode === "closed" &&
      previousMode === "docked" &&
      lastData.viewMode !== "chat" &&
      canSuspendNative &&
      environment.parentNode === panel
    ) {
      closeDetails();
      suspendedNativeBody = true;
      updateIndicators();
      return true;
    }
    if (
      layoutMode === "docked" &&
      suspendedNativeBody &&
      canSuspendNative &&
      environment.parentNode === panel
    ) {
      suspendedNativeBody = false;
      renderPanelBody();
      return true;
    }
    suspendedNativeBody = false;
    if (aside) {
      if (layoutMode === "closed") aside.show(false);
      else aside.show(true, props({presentation:layoutMode}));
    } else {
      if (environment.parentNode === panel) releaseBody();
      if (effectiveOpen) mountBody();
    }
    if (!hasNativeBody()) updateIndicators();
    return true;
  }

  function updateMeter() {
    const context = lastData.telemetry?.context;
    occupancy = context && contextReading(context, locale);
    if (!occupancy) {
      contextMeterPill.replaceChildren();
      contextMeterPill.removeAttribute("aria-label");
      contextMeterPill.removeAttribute("title");
      return;
    }
    const {percent, label, counts} = occupancy;
    const aria = t("sessionPanel.contextAria", {percent: label});
    contextMeterPill.replaceChildren(createContextRingSvg(doc, percent), doc.createTextNode(label + "%"));
    contextMeterPill.setAttribute("aria-label", aria);
    contextMeterPill.title = counts + " · " + aria;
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

  function updateIndicators(): number {
    const activeTurns = lastData.waitingForInput ? 0 : (lastData.activeSessionRunning ? 1 : lastData.details?.runningTurns ?? 0);
    const subagents = lastData.sessionId && lastData.viewMode === "chat"
      ? lastData.details?.subagents?.activeCount ?? 0 : 0;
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
    return activeTurns;
  }

  function renderPanelBody(): void {
    updateIndicators();
    if (!hasNativeBody()) return;
    const {cwd, location, workspace} = lastData;
    const extraPaths = workspace?.extraPaths;
    if (extraPaths !== renderedExtras) {
      renderedExtras = extraPaths;
      extras.replaceChildren();
      extraPaths?.forEach((path, index) => {
        const child = doc.createElement("div");
        child.className = "rsi-session-folder child" + (index === extraPaths.length - 1 ? " last" : "");
        child.title = path;
        const text = doc.createElement("bdi");
        text.className = "rsi-session-folder-name";
        text.textContent = directoryLabel(path).name;
        child.append(icon(doc, "folder"), text);
        extras.append(child);
      });
    }
    heading.title.textContent = t("sessionPanel.environment");
    if (cwd && location) {
      if (!identity.parentNode) envBody.insertBefore(identity, extras);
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
      const label = directoryLabel(cwd);
      name.textContent = label.name;
      const parentText = location.kind === "ssh"
        ? t("sessionPanel.targetSsh", {target:location.target}) : label.parent;
      origin.hidden = !parentText;
      origin.dir = location.kind === "ssh" ? "ltr" : "rtl";
      locationLabel.textContent = parentText;
      folder.title = t("sessionPanel.workingFolder") + " · " + cwd;
      folder.setAttribute("aria-label", (workspace ? projectName.textContent + " · " : "") + t("sessionPanel.details", {folder:cwd}) +
        (location.kind === "ssh" ? " · " + parentText : ""));
    } else {
      identity.remove();
    }
    const agents = lastData.details?.subagents;
    if (agents?.byParent.size) {
      if (!activity) {
        activity = createSessionActivity(doc, slots, options.panelSlots ?? {}, options.onSelectSubagent, dismissOverlay, options.onInspectSubagent);
        ordered.append(activity.element, t("sessionPanel.activity"));
      }
      activity.update(lastData.sessionId, 0, agents);
    } else {
      releaseActivity();
    }
    showSharedTasks();
    foldGroups();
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
    sandboxVal.textContent = t(sandboxLabels[sandboxMode]);
    sandboxRow.append(sandboxLabel, sandboxVal);

    info.append(sandboxRow);

    const ctxSection = doc.createElement("section");
    ctxSection.className = "rsi-session-panel-section";
    ctxSection.dataset.panelSection = "context";
    const ctxTitle = doc.createElement("h3");
    ctxTitle.textContent = t("sessionPanel.context");
    ctxSection.append(ctxTitle);

    if (occupancy) {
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
    details.replaceChildren(info, foldSection);
    selectFold(lastData.foldMode);
  }

  function setFoldMode(mode: TranscriptViewMode): void {
    if (lastData.foldMode === mode) return;
    lastData = { ...lastData, foldMode: mode };
    selectFold(mode);
  }

  function selectFold(mode: TranscriptViewMode) {
    for (const btn of foldButtons) {
      const isSelected = btn.dataset.foldMode === mode;
      btn.classList.toggle("is-active", isSelected);
      btn.setAttribute("aria-pressed", String(isSelected));
    }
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

  const toggle = () => setOpen(layoutMode === "closed");
  toggleButton.addEventListener("click", toggle);
  contextMeterPill.addEventListener("click", toggleDetails);

  function dismissOverlay() {
    if (layoutMode === "overlay") setOpen(false);
  }

  function onPointerDown(event: PointerEvent) {
    const target = event.target as Element;
    if (panel.contains(target) || toggleButton.contains(target) || contextMeterPill.contains(target) ||
        target.closest?.('[role="menu"], :popover-open, dialog[open]')) return;
    setOpen(false);
  }

  return {
    toggleButton,
    panel,
    contextMeterPill,
    dismissOverlay,
    refreshTools,
    getLayoutMode: () => layoutMode,
    releaseSession() {
      suspendedNativeBody = false;
      if (aside) aside.show(false);
      else if (environment.parentNode === panel) releaseBody();
      activityIcon?.show(false);
    },
    hasNativeBody,
    detailsVisible: () => !details.hidden,
    setFoldMode,
    setSandbox(mode) {
      if (mode === sandboxMode) return;
      sandboxMode = mode;
      sandboxVal.dataset.sessionSandbox = mode || "default";
      sandboxVal.textContent = t(sandboxLabels[mode]);
    },
    showJobs(next) {
      if (!next && !jobs) return;
      jobs = next;
      if (next) {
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
    resize(stageWidth, readingWidth) {
      const room = hasDockRoom(stageWidth, readingWidth);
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
      const meterChanged = changedLocale ||
        previous.telemetry?.context?.used !== data.telemetry?.context?.used ||
        previous.telemetry?.context?.window !== data.telemetry?.context?.window;
      if (meterChanged) updateMeter();
      const viewChanged = changedLocale || previous.sessionId !== data.sessionId || previous.viewMode !== data.viewMode;
      const remounted = viewChanged && applyLayout(previous.sessionId);
      if (viewChanged || meterChanged) syncMeter();
      const environmentChanged = previous.location?.kind !== data.location?.kind ||
        (previous.location?.kind === "ssh" && data.location?.kind === "ssh" && previous.location.target !== data.location.target);
      if (!details.hidden) {
        if (meterChanged || environmentChanged || previous.telemetry?.incomplete !== data.telemetry?.incomplete ||
            previous.workspacePluginCount !== data.workspacePluginCount) renderDetails();
        else if (previous.telemetry?.tokens !== data.telemetry?.tokens) renderUsage();
        if (changedLocale) renderFoldControls();
        else if (previous.foldMode !== data.foldMode) selectFold(data.foldMode);
      }
      if (!remounted && (viewChanged || previous.cwd !== data.cwd || previous.workspace !== data.workspace || environmentChanged ||
          previous.activeSessionRunning !== data.activeSessionRunning ||
          previous.waitingForInput !== data.waitingForInput ||
          previous.details !== data.details)) renderPanelBody();
    },
    dispose() {
      suspendedNativeBody = false;
      doc.removeEventListener("pointerdown", onPointerDown);
      onEndInsetChange?.(0);
      activityIcon?.dispose();
      if (aside) aside.dispose();
      else if (environment.parentNode === panel) releaseBody();
      heading.actions?.dispose();
      panel.remove();
      toggleButton.remove();
      contextMeterPill.remove();
    },
  };
}
