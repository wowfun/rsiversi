import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { pluginDockKey, type createDockStore } from "../kernel/dockkit.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import {
  type MountedSandboxSurface,
  SandboxFramePool,
  mountSandboxEsmSurface,
} from "../kernel/plugin-sandbox-host.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { resolveEffectiveTheme } from "../kernel/theme.ts";
import type {
  HistoricalSurfaceSummary,
  LoadedWorkspacePluginWire,
  PublishedSurfaceWire,
  SandboxCapabilityWire,
  SurfaceActionSpecWire,
  SurfacePayloadWire,
  UiViewWire,
  WorkbenchController,
} from "../models/session-store.ts";

const MAXIMUM_INTERPOLATED_ACTION_CHARS = 65_536;
export const SESSION_SURFACE_PLUGIN_ID = "session-surface";
export const WORKSPACE_SURFACE_PLUGIN_ID = "workspace-plugin";

export interface SurfaceActionDeps {
  controller: WorkbenchController;
  dock: ReturnType<typeof createDockStore>;
  bridge: DesktopBridgeClient;
}

export function interpolateSurfaceTemplate(
  template: string,
  fields: ReadonlyMap<string, string>,
): string {
  const expanded = template.replace(/\{([A-Za-z0-9._-]+)\}/g, (_, key: string) => {
    return fields.get(key) ?? "";
  });
  return expanded.length > MAXIMUM_INTERPOLATED_ACTION_CHARS
    ? expanded.slice(0, MAXIMUM_INTERPOLATED_ACTION_CHARS)
    : expanded;
}

export async function executeSurfaceAction(
  spec: SurfaceActionSpecWire,
  fields: ReadonlyMap<string, string>,
  deps: SurfaceActionDeps,
): Promise<void> {
  if (spec.kind === "prefill_prompt") {
    const promptText = interpolateSurfaceTemplate(spec.template, fields);
    deps.controller.prefillPrompt(promptText);
    return;
  }
  if (spec.kind === "open_diff") {
    if (!deps.controller.store.getSnapshot().activeSessionId) {
      deps.controller.store.setState(s => ({
        ...s,
        lastError: t("surface.noActiveSession"),
      }));
      return;
    }
    deps.dock.selectRightTab({ kind: "builtin", tab: "review" });
    await deps.controller.loadDiffReview({kind: "open", path: spec.path});
    return;
  }
  if (spec.kind === "copy_text") {
    const text = interpolateSurfaceTemplate(spec.text, fields);
    await deps.bridge.copyText(text);
  }
}

export interface DeclarativeRenderOptions {
  readOnly?: boolean;
  actions?: Record<string, SurfaceActionSpecWire>;
  fieldsState?: Map<string, string>;
  onAction?: (spec: SurfaceActionSpecWire, fields: ReadonlyMap<string, string>) => void;
}

export function renderDeclarativeViewBody(
  doc: Document,
  view: UiViewWire,
  options: DeclarativeRenderOptions = {},
): HTMLElement {
  const readOnly = Boolean(options.readOnly);
  const fields = options.fieldsState ?? new Map<string, string>();
  const body = doc.createElement("div");
  body.className = "rsi-surface-body";

  let pendingButtonBar: HTMLElement | null = null;
  const flushButtons = () => {
    if (pendingButtonBar) {
      body.appendChild(pendingButtonBar);
      pendingButtonBar = null;
    }
  };

  for (const el of view.elements) {
    if (el.kind === "button") {
      if (!pendingButtonBar) {
        pendingButtonBar = doc.createElement("div");
        pendingButtonBar.className = "rsi-surface-actions";
      }
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "rsi-btn";
      btn.dataset.surfaceAction = el.action;
      btn.textContent = el.label;
      const actionSpec = options.actions?.[el.action];
      if (readOnly || !actionSpec || !options.onAction) {
        btn.disabled = true;
      } else {
        const handler = options.onAction;
        btn.addEventListener("click", () => {
          handler(actionSpec, fields);
        });
      }
      pendingButtonBar.appendChild(btn);
      continue;
    }

    flushButtons();

    if (el.kind === "text") {
      const p = doc.createElement("p");
      p.className = "rsi-surface-text";
      p.textContent = el.text;
      body.appendChild(p);
    } else if (el.kind === "code") {
      const pre = doc.createElement("pre");
      pre.className = "rsi-surface-code";
      const code = doc.createElement("code");
      code.textContent = el.text;
      pre.appendChild(code);
      body.appendChild(pre);
    } else if (el.kind === "field") {
      const row = doc.createElement("div");
      row.className = "rsi-surface-field-row";
      const label = doc.createElement("span");
      label.className = "rsi-surface-field-label";
      label.textContent = el.label;
      const val = doc.createElement("span");
      val.className = "rsi-surface-field-value";
      val.textContent = el.value;
      row.append(label, val);
      body.appendChild(row);
    } else if (el.kind === "input") {
      if (!fields.has(el.name)) {
        fields.set(el.name, el.value);
      }
      const initialVal = fields.get(el.name) ?? el.value;
      const wrapper = doc.createElement("div");
      wrapper.className = "rsi-field";
      const label = doc.createElement("label");
      label.textContent = el.label;

      if (el.multiline) {
        const textarea = doc.createElement("textarea");
        textarea.className = "rsi-input";
        textarea.rows = 3;
        textarea.name = el.name;
        textarea.value = initialVal;
        textarea.disabled = readOnly;
        textarea.setAttribute("aria-label", el.label);
        if (!readOnly) {
          textarea.addEventListener("input", () => {
            fields.set(el.name, textarea.value);
          });
        }
        wrapper.append(label, textarea);
      } else {
        const input = doc.createElement("input");
        input.type = "text";
        input.className = "rsi-input";
        input.name = el.name;
        input.value = initialVal;
        input.disabled = readOnly;
        input.setAttribute("aria-label", el.label);
        if (!readOnly) {
          input.addEventListener("input", () => {
            fields.set(el.name, input.value);
          });
        }
        wrapper.append(label, input);
      }
      body.appendChild(wrapper);
    }
  }

  flushButtons();
  return body;
}

export function renderHistoricalSurfaceEntry(
  doc: Document,
  summary: HistoricalSurfaceSummary,
): HTMLElement {
  const card = doc.createElement("div");
  card.className = "rsi-surface-card is-historical";
  card.dataset.historicalSurfaceId = summary.surfaceId;
  card.dataset.historicalSurfaceKind = summary.kind;

  const header = doc.createElement("div");
  header.className = "rsi-surface-header";
  const titleGroup = doc.createElement("div");
  titleGroup.className = "rsi-surface-title-group";
  const title = doc.createElement("span");
  title.className = "rsi-surface-title";
  title.textContent =
    summary.kind === "declarative" ? summary.view.title || summary.surfaceId : summary.title;
  const badge = doc.createElement("span");
  badge.className = "rsi-surface-badge";
  badge.textContent =
    summary.kind === "declarative" ? t("surface.historicalView") : t("surface.historicalSandbox");
  titleGroup.append(title, badge);
  header.appendChild(titleGroup);
  card.appendChild(header);

  if (summary.kind === "declarative") {
    card.appendChild(renderDeclarativeViewBody(doc, summary.view, { readOnly: true }));
  } else {
    const note = doc.createElement("p");
    note.className = "rsi-muted-note";
    note.textContent = t("surface.historicalSandbox");
    card.appendChild(note);
  }
  return card;
}

function payloadTitle(fallbackId: string, payload: SurfacePayloadWire): string {
  if (payload.kind === "declarative") {
    return payload.view.title.trim() || fallbackId;
  }
  return payload.title.trim() || fallbackId;
}

function capabilitiesSignature(caps: readonly SandboxCapabilityWire[] | undefined): string {
  return [...(caps ?? [])].sort().join(",");
}

function surfaceIdentitySignature(
  scopePrefix: string,
  surfaceId: string,
  slot: string,
  revisionOrHash: string | number,
  payload: SurfacePayloadWire,
  locale: string,
  canGraduate: boolean,
): string {
  if (payload.kind === "sandbox_esm") {
    return `${scopePrefix}|${surfaceId}|${slot}|${locale}|grad=${canGraduate ? 1 : 0}|sandbox_esm|${payload.title}|${capabilitiesSignature(payload.capabilities)}|${payload.module_js}`;
  }
  return `${scopePrefix}|${surfaceId}|${revisionOrHash}|${slot}|${locale}|grad=${canGraduate ? 1 : 0}`;
}

interface BuiltSurfaceCard {
  el: HTMLElement;
  revBadge: HTMLElement;
  sandboxHost: MountedSandboxSurface | null;
  setDisplayedRevision(revision: number): void;
  dispose(): void;
}

export interface SessionSurfacesCoordinator {
  readonly pool: SandboxFramePool;
  sync(): void;
  dispose(): void;
}

export function createSessionSurfacesCoordinator(deps: {
  doc: Document;
  win?: Window & typeof globalThis;
  stripRoot: HTMLElement;
  controller: WorkbenchController;
  slots: SlotRegistry;
  dock: ReturnType<typeof createDockStore>;
  bridge: DesktopBridgeClient;
  sandboxPool?: SandboxFramePool;
  sandboxInitTimeoutMs?: number;
}): SessionSurfacesCoordinator {
  const { doc, stripRoot, controller, slots, dock, bridge } = deps;
  const pool = deps.sandboxPool ?? new SandboxFramePool();
  const dismissedRevisions = new Map<string, string | number>();
  const autoOpenedRevisions = new Map<string, string | number>();
  const draftFieldsByRevision = new Map<string, Map<string, string>>();
  const mountedStripCards = new Map<
    string,
    { card: BuiltSurfaceCard; idSig: string; frameUpdate: string }
  >();
  const activeSessionDockCards = new Map<string, BuiltSurfaceCard>();
  const activeWorkspaceDockCards = new Map<string, BuiltSurfaceCard>();
  const latestSessionSurfaces = new Map<string, PublishedSurfaceWire>();

  let currentSessionSlotGenId: string | null = null;
  let sessionSlotGenSeq = 0;
  let lastSessionDockIdentitySig = "";

  let currentWsSlotGenId: string | null = null;
  let wsSlotGenSeq = 0;
  let lastWsDockIdentitySig = "";

  const clearSessionSlotGeneration = () => {
    for (const [, c] of activeSessionDockCards) c.dispose();
    activeSessionDockCards.clear();
    if (currentSessionSlotGenId) {
      slots.discardGeneration(currentSessionSlotGenId);
      currentSessionSlotGenId = null;
    }
    lastSessionDockIdentitySig = "";
  };

  const clearWorkspaceSlotGeneration = () => {
    for (const [, c] of activeWorkspaceDockCards) c.dispose();
    activeWorkspaceDockCards.clear();
    if (currentWsSlotGenId) {
      slots.discardGeneration(currentWsSlotGenId);
      currentWsSlotGenId = null;
    }
    lastWsDockIdentitySig = "";
  };

  const buildCard = (opts: {
    source: "session" | "workspace";
    scopeKey: string;
    surfaceId: string;
    slot: "right_dock_tab" | "transcript_card";
    badgeText: string;
    revisionNum: number;
    dismissToken: string | number;
    payload: SurfacePayloadWire;
    canGraduate: boolean;
    isScopeStillActive: () => boolean;
  }): BuiltSurfaceCard => {
    const card = doc.createElement("section");
    card.className = "rsi-surface-card";
    card.dataset.surfaceSource = opts.source;
    card.dataset.surfaceId = opts.surfaceId;
    card.dataset.surfaceRevision = String(opts.dismissToken);
    card.dataset.surfaceKind = opts.payload.kind;
    card.dataset.surfaceSlot = opts.slot;

    const header = doc.createElement("div");
    header.className = "rsi-surface-header";
    const titleGroup = doc.createElement("div");
    titleGroup.className = "rsi-surface-title-group";
    const titleEl = doc.createElement("span");
    titleEl.className = "rsi-surface-title";
    const resolvedTitle = payloadTitle(opts.surfaceId, opts.payload);
    titleEl.textContent = resolvedTitle;
    titleEl.title = resolvedTitle;

    const revBadge = doc.createElement("span");
    revBadge.className = "rsi-surface-badge";
    revBadge.textContent = opts.badgeText;
    titleGroup.append(titleEl, revBadge);

    const restoreFocusIfContained = (targetEl: HTMLElement) => {
      const active = doc.activeElement;
      if (!active || typeof targetEl.contains !== "function" || !targetEl.contains(active)) return;
      queueMicrotask(() => {
        if (typeof doc.querySelector !== "function") return;
        const fallback =
          doc.querySelector<HTMLElement>('.rsi-right-dock [role="tab"][aria-selected="true"]') ??
          doc.querySelector<HTMLElement>('textarea[name="prompt"]');
        fallback?.focus();
      });
    };

    const dismissKey = `${opts.source}:${opts.scopeKey}:${opts.surfaceId}`;
    const dismissThisSurface = () => {
      restoreFocusIfContained(card);
      const token =
        opts.source === "session"
          ? (latestSessionSurfaces.get(`${opts.scopeKey}:${opts.surfaceId}`)?.revision ??
              opts.dismissToken)
          : opts.dismissToken;
      dismissedRevisions.set(dismissKey, token);
      sync();
    };

    let displayedRevision = opts.revisionNum;
    const headerActions = doc.createElement("div");
    headerActions.className = "rsi-composer-group";

    if (opts.source === "session" && opts.canGraduate) {
      const gradGroup = doc.createElement("span");
      gradGroup.className = "rsi-composer-group";

      const renderDefaultGradBtn = () => {
        gradGroup.replaceChildren();
        const gradBtn = doc.createElement("button");
        gradBtn.type = "button";
        gradBtn.className = "rsi-btn";
        gradBtn.dataset.action = "graduate-surface";
        gradBtn.textContent = t("surface.graduate");
        gradBtn.addEventListener("click", () => {
          if (gradBtn.disabled || !opts.isScopeStillActive()) return;
          const revToSave = displayedRevision;
          gradBtn.disabled = true;
          gradBtn.textContent = t("surface.graduating");
          void controller
            .graduateSurfaceToWorkspace(opts.surfaceId, revToSave, { overwrite: false })
            .then(outcome => {
              if (!opts.isScopeStillActive()) return;
              if (outcome.status === "conflict_exists") {
                gradGroup.replaceChildren();
                const confirmBtn = doc.createElement("button");
                confirmBtn.type = "button";
                confirmBtn.className = "rsi-btn rsi-btn-danger";
                confirmBtn.dataset.action = "confirm-replace-surface";
                confirmBtn.textContent = t("surface.graduateReplace", { id: outcome.pluginId });

                const cancelBtn = doc.createElement("button");
                cancelBtn.type = "button";
                cancelBtn.className = "rsi-btn-ghost";
                cancelBtn.dataset.action = "cancel-replace-surface";
                cancelBtn.textContent = t("common.cancel");
                cancelBtn.addEventListener("click", () => {
                  if (!opts.isScopeStillActive()) return;
                  renderDefaultGradBtn();
                });

                confirmBtn.addEventListener("click", () => {
                  if (confirmBtn.disabled || !opts.isScopeStillActive()) return;
                  confirmBtn.disabled = true;
                  cancelBtn.disabled = true;
                  confirmBtn.textContent = t("surface.graduating");
                  void controller
                    .graduateSurfaceToWorkspace(opts.surfaceId, revToSave, {
                      pluginId: outcome.pluginId,
                      overwrite: true,
                    })
                    .finally(() => {
                      if (opts.isScopeStillActive()) {
                        renderDefaultGradBtn();
                      }
                    });
                });

                gradGroup.append(confirmBtn, cancelBtn);
                return;
              }
              gradBtn.disabled = false;
              gradBtn.textContent = t("surface.graduate");
            });
        });
        gradGroup.appendChild(gradBtn);
      };

      renderDefaultGradBtn();
      headerActions.appendChild(gradGroup);
    }

    const closeBtn = doc.createElement("button");
    closeBtn.type = "button";
    closeBtn.className = "rsi-btn-ghost";
    closeBtn.dataset.action = "close-surface";
    closeBtn.textContent = `✕ ${t("surface.close")}`;
    closeBtn.setAttribute("aria-label", `${t("surface.close")} ${resolvedTitle}`);
    closeBtn.addEventListener("click", dismissThisSurface);
    headerActions.appendChild(closeBtn);
    header.append(titleGroup, headerActions);
    card.appendChild(header);

    let sandboxHost: MountedSandboxSurface | null = null;
    const revKey = `${opts.source}:${opts.scopeKey}:${opts.surfaceId}:${opts.dismissToken}`;

    if (opts.payload.kind === "declarative") {
      let fields = draftFieldsByRevision.get(revKey);
      if (!fields) {
        fields = new Map<string, string>();
        draftFieldsByRevision.set(revKey, fields);
      }
      const body = renderDeclarativeViewBody(doc, opts.payload.view, {
        readOnly: false,
        actions: opts.payload.actions,
        fieldsState: fields,
        onAction: (spec, currentFields) => {
          if (!opts.isScopeStillActive()) return;
          void executeSurfaceAction(spec, currentFields, { controller, dock, bridge });
        },
      });
      card.appendChild(body);
    } else {
      const hostContainer = doc.createElement("div");
      hostContainer.className = "rsi-sandbox-host";
      card.appendChild(hostContainer);
      sandboxHost = mountSandboxEsmSurface({
        doc,
        win: deps.win,
        container: hostContainer,
        pool,
        // Ephemeral Session surfaces require one-time operator confirmation on read;
        // graduated workspace plugins already hold explicit owner ContentSha256 + capability approval!
        requireReadConfirmation: opts.source === "session",
        initTimeoutMs: deps.sandboxInitTimeoutMs,
        spec: {
          revision: opts.revisionNum,
          title: resolvedTitle,
          moduleJs: opts.payload.module_js,
          styleCss: opts.payload.style_css,
          props: opts.payload.props,
          capabilities: opts.payload.capabilities ?? [],
          theme: resolveEffectiveTheme(),
        },
        callbacks: {
          isActionValid: opts.isScopeStillActive,
          prefillPrompt: text => {
            if (!opts.isScopeStillActive()) return;
            controller.prefillPrompt(text);
          },
          openDiff: async path => {
            if (!opts.isScopeStillActive()) {
              throw new Error("stale_surface_scope");
            }
            const snap = controller.store.getSnapshot();
            if (!snap.activeSessionId) {
              const err = new Error(t("surface.noActiveSession")) as Error & { code?: string };
              err.code = "no_active_session";
              throw err;
            }
            if (opts.source === "workspace" && snap.activeWorkspaceId !== opts.scopeKey) {
              throw new Error("workspace_mismatch");
            }
            dock.selectRightTab({ kind: "builtin", tab: "review" });
            await controller.loadDiffReview({kind: "open", path});
          },
          copyText: async text => {
            if (!opts.isScopeStillActive()) return;
            await bridge.copyText(text);
          },
          readWorkspaceText: async path => {
            if (!opts.isScopeStillActive()) {
              throw new Error("stale_surface_scope");
            }
            const expectedWsId =
              opts.source === "workspace"
                ? opts.scopeKey
                : (controller.store.getSnapshot().activeWorkspaceId ?? undefined);
            return controller.readWorkspaceText(path, expectedWsId);
          },
          onCloseRequest: dismissThisSurface,
        },
        labels: {
          capacityReached: t("surface.capacityReached"),
          initTimeout: t("surface.initTimeout"),
          navigationBlocked: t("surface.navigationBlocked"),
          retryMount: t("surface.retry"),
          closeSurface: t("surface.close"),
          confirmReadPrompt: path => t("surface.confirmRead", { path }),
          allowRead: t("surface.allowRead"),
          denyRead: t("surface.denyRead"),
        },
      });
    }

    return {
      el: card,
      revBadge,
      sandboxHost,
      setDisplayedRevision(revision: number) {
        displayedRevision = revision;
      },
      dispose() {
        restoreFocusIfContained(card);
        if (sandboxHost) {
          sandboxHost.dispose();
          sandboxHost = null;
        }
      },
    };
  };

  const sync = () => {
    const state = controller.store.getSnapshot();
    const canGraduate = controller.setup.store.getSnapshot().allowed;
    const locale = localeStore.getSnapshot();
    const theme = resolveEffectiveTheme();
    const sessionId = state.activeSessionId;
    const workspaceId = state.activeWorkspaceId;

    latestSessionSurfaces.clear();
    if (sessionId) {
      for (const s of state.liveSurfaces) {
        latestSessionSurfaces.set(`${sessionId}:${s.surface_id}`, s);
      }
    }

    // 1. Reconcile Workspace-scoped approved `.rsi/plugins/` (mounts even when `sessionId === null`
    //    and survives session switches within the same `WorkspaceId`!)
    const visibleWsPlugins: LoadedWorkspacePluginWire[] = workspaceId
      ? state.mountedWorkspacePlugins.filter(
          p =>
            p.workspace_id === workspaceId &&
            dismissedRevisions.get(`workspace:${workspaceId}:${p.plugin_id}`) !== p.content_sha256,
        )
      : [];
    const wsDockPlugins = visibleWsPlugins.filter(p => p.slot === "right_dock_tab");
    const wsCardPlugins = visibleWsPlugins.filter(p => p.slot === "transcript_card");

    const nextWsDockSig = workspaceId
      ? wsDockPlugins
          .map(p =>
            surfaceIdentitySignature(
              `ws:${workspaceId}`,
              p.plugin_id,
              p.slot,
              p.content_sha256,
              p.payload,
              locale,
              false,
            ),
          )
          .join("||")
      : "";

    if (!workspaceId || wsDockPlugins.length === 0) {
      clearWorkspaceSlotGeneration();
    } else if (nextWsDockSig !== lastWsDockIdentitySig) {
      const prevGenId = currentWsSlotGenId;
      for (const [, c] of activeWorkspaceDockCards) c.dispose();
      activeWorkspaceDockCards.clear();

      const nextGenId = `workspace-plugins:${workspaceId}:${++wsSlotGenSeq}`;
      const registrar = slots.forGeneration(nextGenId, WORKSPACE_SURFACE_PLUGIN_ID);
      wsDockPlugins.forEach((plugin, idx) => {
        registrar.register({
          id: plugin.plugin_id,
          slot: "sidebar.right.tab",
          title: payloadTitle(plugin.plugin_id, plugin.payload),
          order: 50 + idx,
          render(container) {
            const built = buildCard({
              source: "workspace",
              scopeKey: workspaceId,
              surfaceId: plugin.plugin_id,
              slot: plugin.slot,
              badgeText: ".rsi/plugins",
              revisionNum: 1,
              dismissToken: plugin.content_sha256,
              payload: plugin.payload,
              canGraduate: false,
              isScopeStillActive: () =>
                controller.store.getSnapshot().activeWorkspaceId === workspaceId,
            });
            activeWorkspaceDockCards.set(plugin.plugin_id, built);
            container.replaceChildren(built.el);
            return () => {
              activeWorkspaceDockCards.delete(plugin.plugin_id);
              built.dispose();
              container.replaceChildren();
            };
          },
        });
      });
      currentWsSlotGenId = nextGenId;
      lastWsDockIdentitySig = nextWsDockSig;
      if (prevGenId) {
        slots.discardGeneration(prevGenId);
      }
    }

    if (workspaceId) {
      for (const plugin of wsDockPlugins) {
        const openKey = `ws:${workspaceId}:${plugin.plugin_id}`;
        if (autoOpenedRevisions.get(openKey) !== plugin.content_sha256) {
          autoOpenedRevisions.set(openKey, plugin.content_sha256);
          dock.autoOpenPluginTab(pluginDockKey(WORKSPACE_SURFACE_PLUGIN_ID, plugin.plugin_id));
        }
      }
    }

    // 2. Reconcile Session-scoped live `SessionSurfaces`
    const visibleSessionSurfaces: PublishedSurfaceWire[] = sessionId
      ? state.liveSurfaces.filter(
          s => dismissedRevisions.get(`session:${sessionId}:${s.surface_id}`) !== s.revision,
        )
      : [];
    const sessionDockSurfaces = visibleSessionSurfaces.filter(s => s.slot === "right_dock_tab");
    const sessionCardSurfaces = visibleSessionSurfaces.filter(s => s.slot === "transcript_card");

    const nextSessionDockSig = sessionId
      ? sessionDockSurfaces
          .map(s =>
            surfaceIdentitySignature(
              `sess:${sessionId}`,
              s.surface_id,
              s.slot,
              s.revision,
              s.payload,
              locale,
              canGraduate,
            ),
          )
          .join("||")
      : "";

    if (!sessionId || sessionDockSurfaces.length === 0) {
      clearSessionSlotGeneration();
    } else if (nextSessionDockSig !== lastSessionDockIdentitySig) {
      const prevGenId = currentSessionSlotGenId;
      for (const [, c] of activeSessionDockCards) c.dispose();
      activeSessionDockCards.clear();

      const nextGenId = `session-surfaces:${sessionId}:${++sessionSlotGenSeq}`;
      const registrar = slots.forGeneration(nextGenId, SESSION_SURFACE_PLUGIN_ID);
      sessionDockSurfaces.forEach((surface, idx) => {
        registrar.register({
          id: surface.surface_id,
          slot: "sidebar.right.tab",
          title: payloadTitle(surface.surface_id, surface.payload),
          order: 100 + idx,
          render(container, context) {
            const latest =
              latestSessionSurfaces.get(`${sessionId}:${surface.surface_id}`) ?? surface;
            const built = buildCard({
              source: "session",
              scopeKey: sessionId,
              surfaceId: latest.surface_id,
              slot: latest.slot,
              badgeText: `v${latest.revision}`,
              revisionNum: latest.revision,
              dismissToken: latest.revision,
              payload: latest.payload,
              canGraduate,
              isScopeStillActive: () =>
                controller.store.getSnapshot().activeSessionId === sessionId &&
                context.isActionValid(),
            });
            activeSessionDockCards.set(surface.surface_id, built);
            container.replaceChildren(built.el);
            return () => {
              activeSessionDockCards.delete(surface.surface_id);
              built.dispose();
              container.replaceChildren();
            };
          },
        });
      });
      currentSessionSlotGenId = nextGenId;
      lastSessionDockIdentitySig = nextSessionDockSig;
      if (prevGenId) {
        slots.discardGeneration(prevGenId);
      }
    } else {
      for (const surface of sessionDockSurfaces) {
        const mountedDock = activeSessionDockCards.get(surface.surface_id);
        if (mountedDock && surface.payload.kind === "sandbox_esm" && mountedDock.sandboxHost) {
          const updated = mountedDock.sandboxHost.update({
            revision: surface.revision,
            props: surface.payload.props,
            styleCss: surface.payload.style_css,
            theme,
          });
          if (updated) {
            mountedDock.setDisplayedRevision(surface.revision);
            mountedDock.el.dataset.surfaceRevision = String(surface.revision);
            mountedDock.revBadge.textContent = `v${surface.revision}`;
          } else {
            lastSessionDockIdentitySig = "";
            sync();
            return;
          }
        }
      }
    }

    if (sessionId) {
      for (const surface of sessionDockSurfaces) {
        const openKey = `sess:${sessionId}:${surface.surface_id}`;
        if (autoOpenedRevisions.get(openKey) !== surface.revision) {
          autoOpenedRevisions.set(openKey, surface.revision);
          dock.autoOpenPluginTab(pluginDockKey(SESSION_SURFACE_PLUGIN_ID, surface.surface_id));
        }
      }
    }

    // 3. Reconcile `transcript_card` strip (Workspace plugins followed by Session live surfaces)
    interface StripDescriptor {
      mountKey: string;
      source: "workspace" | "session";
      scopeKey: string;
      surfaceId: string;
      slot: "transcript_card";
      badgeText: string;
      revisionNum: number;
      dismissToken: string | number;
      payload: SurfacePayloadWire;
      canGraduate: boolean;
      isScopeStillActive: () => boolean;
    }

    const stripDescriptors: StripDescriptor[] = [];
    if (workspaceId) {
      for (const p of wsCardPlugins) {
        stripDescriptors.push({
          mountKey: `workspace:${workspaceId}:${p.plugin_id}`,
          source: "workspace",
          scopeKey: workspaceId,
          surfaceId: p.plugin_id,
          slot: "transcript_card",
          badgeText: ".rsi/plugins",
          revisionNum: 1,
          dismissToken: p.content_sha256,
          payload: p.payload,
          canGraduate: false,
          isScopeStillActive: () =>
            controller.store.getSnapshot().activeWorkspaceId === workspaceId,
        });
      }
    }
    if (sessionId) {
      for (const s of sessionCardSurfaces) {
        stripDescriptors.push({
          mountKey: `session:${sessionId}:${s.surface_id}`,
          source: "session",
          scopeKey: sessionId,
          surfaceId: s.surface_id,
          slot: "transcript_card",
          badgeText: `v${s.revision}`,
          revisionNum: s.revision,
          dismissToken: s.revision,
          payload: s.payload,
          canGraduate,
          isScopeStillActive: () =>
            controller.store.getSnapshot().activeSessionId === sessionId,
        });
      }
    }

    if (stripDescriptors.length === 0) {
      for (const [, rec] of mountedStripCards) {
        rec.card.dispose();
        rec.card.el.remove();
      }
      mountedStripCards.clear();
      stripRoot.hidden = true;
    } else {
      stripRoot.hidden = false;
      const activeKeys = new Set(stripDescriptors.map(d => d.mountKey));
      for (const [k, rec] of mountedStripCards) {
        if (!activeKeys.has(k)) {
          rec.card.dispose();
          rec.card.el.remove();
          mountedStripCards.delete(k);
        }
      }

      let cursor: ChildNode | null = stripRoot.firstChild;
      for (const desc of stripDescriptors) {
        const idSig = surfaceIdentitySignature(
          `${desc.source}:${desc.scopeKey}`,
          desc.surfaceId,
          desc.slot,
          desc.dismissToken,
          desc.payload,
          locale,
          desc.canGraduate,
        );
        const frameUpdate = desc.payload.kind === "sandbox_esm" ? `${desc.dismissToken}|${theme}` : "";
        const existing = mountedStripCards.get(desc.mountKey);
        let el: HTMLElement;
        if (existing && existing.idSig === idSig && existing.frameUpdate === frameUpdate) {
          el = existing.card.el;
        } else if (
          existing &&
          existing.idSig === idSig &&
          desc.payload.kind === "sandbox_esm" &&
          existing.card.sandboxHost &&
          existing.card.sandboxHost.update({
            revision: desc.revisionNum,
            props: desc.payload.props,
            styleCss: desc.payload.style_css,
            theme,
          })
        ) {
          existing.card.setDisplayedRevision(desc.revisionNum);
          existing.card.el.dataset.surfaceRevision = String(desc.dismissToken);
          existing.card.revBadge.textContent = desc.badgeText;
          existing.frameUpdate = frameUpdate;
          el = existing.card.el;
        } else {
          const built = buildCard(desc);
          if (existing) {
            const wasCursor = existing.card.el === cursor;
            existing.card.dispose();
            existing.card.el.replaceWith(built.el);
            if (wasCursor) {
              cursor = built.el;
            }
          }
          mountedStripCards.set(desc.mountKey, { card: built, idSig, frameUpdate });
          el = built.el;
        }
        if (el !== cursor) {
          stripRoot.insertBefore(el, cursor);
        } else {
          cursor = cursor.nextSibling;
        }
      }
    }

    const liveRevKeys = new Set<string>();
    if (workspaceId) {
      for (const p of visibleWsPlugins) {
        liveRevKeys.add(`workspace:${workspaceId}:${p.plugin_id}:${p.content_sha256}`);
      }
    }
    if (sessionId) {
      for (const s of visibleSessionSurfaces) {
        liveRevKeys.add(`session:${sessionId}:${s.surface_id}:${s.revision}`);
      }
    }
    for (const k of draftFieldsByRevision.keys()) {
      if (!liveRevKeys.has(k)) {
        draftFieldsByRevision.delete(k);
      }
    }
  };

  return {
    pool,
    sync,
    dispose() {
      clearSessionSlotGeneration();
      clearWorkspaceSlotGeneration();
      for (const [, rec] of mountedStripCards) {
        rec.card.dispose();
        rec.card.el.remove();
      }
      mountedStripCards.clear();
      draftFieldsByRevision.clear();
      dismissedRevisions.clear();
      autoOpenedRevisions.clear();
      latestSessionSurfaces.clear();
    },
  };
}
