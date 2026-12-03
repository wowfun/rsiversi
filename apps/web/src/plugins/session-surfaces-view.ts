import type { DesktopBridgeClient } from "../kernel/desktop-bridge.ts";
import { pluginDockKey, type createDockStore } from "../kernel/dockkit.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import {
  type MountedSandboxSurface,
  SandboxFramePool,
  mountSandboxEsmSurface,
} from "../kernel/plugin-sandbox-host.ts";
import type { SlotRegistry } from "../kernel/slots.ts";
import { themeStore } from "../kernel/theme.ts";
import type {
  HistoricalSurfaceSummary,
  PublishedSurfaceWire,
  SandboxCapabilityWire,
  SurfaceActionSpecWire,
  UiViewWire,
  WorkbenchController,
} from "../models/session-store.ts";

const MAXIMUM_INTERPOLATED_ACTION_CHARS = 65_536;
export const SESSION_SURFACE_PLUGIN_ID = "session-surface";

export function resolveEffectiveTheme(): "light" | "dark" {
  const pref = themeStore.getSnapshot().preference;
  if (pref === "dark") return "dark";
  if (pref === "light") return "light";
  if (typeof window !== "undefined" && typeof window.matchMedia === "function") {
    return window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }
  return "light";
}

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
    deps.dock.selectRightTab({ kind: "builtin", tab: "review" });
    await deps.controller.loadDiffReview(spec.path);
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

function surfaceTitle(surface: PublishedSurfaceWire): string {
  if (surface.payload.kind === "declarative") {
    return surface.payload.view.title.trim() || surface.surface_id;
  }
  return surface.payload.title.trim() || surface.surface_id;
}

function capabilitiesSignature(caps: readonly SandboxCapabilityWire[] | undefined): string {
  return [...(caps ?? [])].sort().join(",");
}

function surfaceIdentitySignature(
  sessionId: string,
  surface: PublishedSurfaceWire,
  locale: string,
): string {
  if (surface.payload.kind === "sandbox_esm") {
    return `${sessionId}|${surface.surface_id}|${surface.slot}|${locale}|sandbox_esm|${surface.payload.title}|${capabilitiesSignature(surface.payload.capabilities)}|${surface.payload.module_js}`;
  }
  return `${sessionId}|${surface.surface_id}|${surface.revision}|${surface.slot}|${locale}|${JSON.stringify(surface.payload)}`;
}

interface BuiltSurfaceCard {
  el: HTMLElement;
  revBadge: HTMLElement;
  sandboxHost: MountedSandboxSurface | null;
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
  const dismissedRevisions = new Map<string, number>();
  const autoOpenedRevisions = new Map<string, number>();
  const draftFieldsByRevision = new Map<string, Map<string, string>>();
  const mountedStripCards = new Map<
    string,
    { card: BuiltSurfaceCard; idSig: string; fullSig: string }
  >();
  const activeDockCards = new Map<string, BuiltSurfaceCard>();
  const latestSurfacesByKey = new Map<string, PublishedSurfaceWire>();

  let currentSlotGenId: string | null = null;
  let slotGenSeq = 0;
  let lastDockIdentitySignature = "";

  const clearSlotGeneration = () => {
    for (const [, dockCard] of activeDockCards) {
      dockCard.dispose();
    }
    activeDockCards.clear();
    if (currentSlotGenId) {
      slots.discardGeneration(currentSlotGenId);
      currentSlotGenId = null;
    }
    lastDockIdentitySignature = "";
  };

  const buildLiveSurfaceCard = (
    sessionId: string,
    surface: PublishedSurfaceWire,
    isActionValidExtra?: () => boolean,
  ): BuiltSurfaceCard => {
    const card = doc.createElement("section");
    card.className = "rsi-surface-card";
    card.dataset.surfaceId = surface.surface_id;
    card.dataset.surfaceRevision = String(surface.revision);
    card.dataset.surfaceKind = surface.payload.kind;
    card.dataset.surfaceSlot = surface.slot;

    const header = doc.createElement("div");
    header.className = "rsi-surface-header";
    const titleGroup = doc.createElement("div");
    titleGroup.className = "rsi-surface-title-group";
    const titleEl = doc.createElement("span");
    titleEl.className = "rsi-surface-title";
    const resolvedTitle = surfaceTitle(surface);
    titleEl.textContent = resolvedTitle;
    titleEl.title = resolvedTitle;

    const revBadge = doc.createElement("span");
    revBadge.className = "rsi-surface-badge";
    revBadge.textContent = `v${surface.revision}`;
    titleGroup.append(titleEl, revBadge);

    const dismissThisSurface = () => {
      const latestRev =
        latestSurfacesByKey.get(`${sessionId}:${surface.surface_id}`)?.revision ?? surface.revision;
      dismissedRevisions.set(`${sessionId}:${surface.surface_id}`, latestRev);
      sync();
    };

    const headerActions = doc.createElement("div");
    headerActions.className = "rsi-composer-group";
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
    const revKey = `${sessionId}:${surface.surface_id}:${surface.revision}`;

    if (surface.payload.kind === "declarative") {
      let fields = draftFieldsByRevision.get(revKey);
      if (!fields) {
        fields = new Map<string, string>();
        draftFieldsByRevision.set(revKey, fields);
      }
      const body = renderDeclarativeViewBody(doc, surface.payload.view, {
        readOnly: false,
        actions: surface.payload.actions,
        fieldsState: fields,
        onAction: (spec, currentFields) => {
          if (controller.store.getSnapshot().activeSessionId !== sessionId) return;
          if (isActionValidExtra && !isActionValidExtra()) return;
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
        isDesktop: bridge.isDesktop,
        requireReadConfirmation: true,
        initTimeoutMs: deps.sandboxInitTimeoutMs,
        spec: {
          revision: surface.revision,
          title: resolvedTitle,
          moduleJs: surface.payload.module_js,
          styleCss: surface.payload.style_css,
          props: surface.payload.props,
          capabilities: surface.payload.capabilities ?? [],
          theme: resolveEffectiveTheme(),
        },
        callbacks: {
          isActionValid: () =>
            controller.store.getSnapshot().activeSessionId === sessionId &&
            (isActionValidExtra ? isActionValidExtra() : true),
          prefillPrompt: text => {
            controller.prefillPrompt(text);
          },
          openDiff: async path => {
            dock.selectRightTab({ kind: "builtin", tab: "review" });
            await controller.loadDiffReview(path);
          },
          copyText: async text => {
            await bridge.copyText(text);
          },
          readWorkspaceText: async path => {
            return controller.readWorkspaceText(path);
          },
          onCloseRequest: dismissThisSurface,
        },
        labels: {
          desktopDisabled: t("surface.desktopDisabled"),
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
      dispose() {
        if (sandboxHost) {
          sandboxHost.dispose();
          sandboxHost = null;
        }
      },
    };
  };

  const sync = () => {
    const state = controller.store.getSnapshot();
    const locale = localeStore.getSnapshot();
    const theme = resolveEffectiveTheme();
    const sessionId = state.activeSessionId;

    latestSurfacesByKey.clear();
    if (sessionId) {
      for (const s of state.liveSurfaces) {
        latestSurfacesByKey.set(`${sessionId}:${s.surface_id}`, s);
      }
    }

    if (!sessionId || state.liveSurfaces.length === 0) {
      clearSlotGeneration();
      for (const [, rec] of mountedStripCards) {
        rec.card.dispose();
        rec.card.el.remove();
      }
      mountedStripCards.clear();
      stripRoot.hidden = true;
      return;
    }

    const visible = state.liveSurfaces.filter(
      s => dismissedRevisions.get(`${sessionId}:${s.surface_id}`) !== s.revision,
    );

    const dockSurfaces = visible.filter(s => s.slot === "right_dock_tab");
    const cardSurfaces = visible.filter(s => s.slot === "transcript_card");

    const nextDockIdentitySignature = dockSurfaces
      .map(s => surfaceIdentitySignature(sessionId, s, locale))
      .join("||");

    if (dockSurfaces.length === 0) {
      clearSlotGeneration();
    } else if (nextDockIdentitySignature !== lastDockIdentitySignature) {
      const prevGenId = currentSlotGenId;
      for (const [, dockCard] of activeDockCards) {
        dockCard.dispose();
      }
      activeDockCards.clear();

      const nextGenId = `session-surfaces:${sessionId}:${++slotGenSeq}`;
      const registrar = slots.forGeneration(nextGenId, SESSION_SURFACE_PLUGIN_ID);
      dockSurfaces.forEach((surface, idx) => {
        registrar.register({
          id: surface.surface_id,
          slot: "sidebar.right.tab",
          title: surfaceTitle(surface),
          order: 100 + idx,
          render(container, context) {
            const latest =
              latestSurfacesByKey.get(`${sessionId}:${surface.surface_id}`) ?? surface;
            const built = buildLiveSurfaceCard(sessionId, latest, context.isActionValid);
            activeDockCards.set(surface.surface_id, built);
            container.replaceChildren(built.el);
            return () => {
              activeDockCards.delete(surface.surface_id);
              built.dispose();
              container.replaceChildren();
            };
          },
        });
      });
      currentSlotGenId = nextGenId;
      lastDockIdentitySignature = nextDockIdentitySignature;
      if (prevGenId) {
        slots.discardGeneration(prevGenId);
      }
    } else {
      // Same dock identity signature: update active `sandbox_esm` dock cards in-place on props/style/theme changes!
      for (const surface of dockSurfaces) {
        const mountedDock = activeDockCards.get(surface.surface_id);
        if (mountedDock && surface.payload.kind === "sandbox_esm" && mountedDock.sandboxHost) {
          const updated = mountedDock.sandboxHost.update({
            revision: surface.revision,
            props: surface.payload.props,
            styleCss: surface.payload.style_css,
            theme,
          });
          if (updated) {
            mountedDock.el.dataset.surfaceRevision = String(surface.revision);
            mountedDock.revBadge.textContent = `v${surface.revision}`;
          } else {
            // Force slot re-render if the frame had terminated and a new revision arrived!
            lastDockIdentitySignature = "";
            sync();
            return;
          }
        }
      }
    }

    for (const surface of dockSurfaces) {
      const openKey = `${sessionId}:${surface.surface_id}`;
      if (autoOpenedRevisions.get(openKey) !== surface.revision) {
        autoOpenedRevisions.set(openKey, surface.revision);
        dock.autoOpenPluginTab(pluginDockKey(SESSION_SURFACE_PLUGIN_ID, surface.surface_id));
      }
    }

    if (cardSurfaces.length === 0) {
      for (const [, rec] of mountedStripCards) {
        rec.card.dispose();
        rec.card.el.remove();
      }
      mountedStripCards.clear();
      stripRoot.hidden = true;
    } else {
      stripRoot.hidden = false;
      const activeIds = new Set(cardSurfaces.map(s => s.surface_id));
      for (const [id, rec] of mountedStripCards) {
        if (!activeIds.has(id)) {
          rec.card.dispose();
          rec.card.el.remove();
          mountedStripCards.delete(id);
        }
      }

      let cursor: ChildNode | null = stripRoot.firstChild;
      for (const surface of cardSurfaces) {
        const idSig = surfaceIdentitySignature(sessionId, surface, locale);
        const fullSig = `${idSig}|rev=${surface.revision}|theme=${theme}|${JSON.stringify(surface.payload)}`;
        const existing = mountedStripCards.get(surface.surface_id);
        let el: HTMLElement;
        if (existing && existing.fullSig === fullSig) {
          el = existing.card.el;
        } else if (
          existing &&
          existing.idSig === idSig &&
          surface.payload.kind === "sandbox_esm" &&
          existing.card.sandboxHost &&
          existing.card.sandboxHost.update({
            revision: surface.revision,
            props: surface.payload.props,
            styleCss: surface.payload.style_css,
            theme,
          })
        ) {
          existing.card.el.dataset.surfaceRevision = String(surface.revision);
          existing.card.revBadge.textContent = `v${surface.revision}`;
          existing.fullSig = fullSig;
          el = existing.card.el;
        } else {
          const built = buildLiveSurfaceCard(sessionId, surface);
          if (existing) {
            existing.card.dispose();
            existing.card.el.replaceWith(built.el);
          }
          mountedStripCards.set(surface.surface_id, { card: built, idSig, fullSig });
          el = built.el;
        }
        if (el !== cursor) {
          stripRoot.insertBefore(el, cursor);
        } else {
          cursor = cursor.nextSibling;
        }
      }
    }
  };

  return {
    pool,
    sync,
    dispose() {
      clearSlotGeneration();
      for (const [, rec] of mountedStripCards) {
        rec.card.dispose();
        rec.card.el.remove();
      }
      mountedStripCards.clear();
    },
  };
}
