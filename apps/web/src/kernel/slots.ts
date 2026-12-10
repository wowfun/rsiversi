import { t } from "./i18n.ts";

export type SlotName =
  | "shell.bottom"
  | "shell.overlay"
  | "sidebar.brand.mark"
  | "sidebar.brand.name"
  | "sidebar.footer.action"
  | "sidebar.panellist.actions"
  | "sidebar.settings"
  | "conversation.hero.brand.mark"
  | "conversation.turn.renderer"
  | "conversation.composer.toolbar"
  | "sidebar.right.tab"
  | "settings.header"
  | "settings.action"
  | "settings.navigation.action"
  | "settings.close"
  | "settings.general.group"
  | "settings.general.item"
  | "settings.general.group.display.item"
  | "settings.general.group.interaction.item"
  | "settings.general.group.notifications.item"
  | "settings.general.group.data.item"
  | "settings.general.group.updates.item"
  | "settings.section";

export interface SlotRenderContext {
  sessionId: string | null;
  instanceId: string;
  /** Session-scoped action token invalidated immediately on unmount or session switch. */
  isActionValid: () => boolean;
  props?: Record<string, unknown>;
}

export type SlotRenderer = (
  container: HTMLElement,
  context: SlotRenderContext,
) => void | (() => void);

export interface RegisteredSlotContribution {
  id: string;
  slot: SlotName;
  pluginId: string;
  pluginGenerationId?: string;
  order: number;
  title?: string;
  render: SlotRenderer;
}

export interface SlotRegistrar {
  register(
    contribution: Omit<RegisteredSlotContribution, "pluginId" | "pluginGenerationId"> & {
      pluginId?: string;
    },
  ): () => void;
}

function compareContributions(
  a: RegisteredSlotContribution,
  b: RegisteredSlotContribution,
): number {
  return (
    a.order - b.order ||
    a.pluginId.localeCompare(b.pluginId) ||
    a.id.localeCompare(b.id) ||
    (a.pluginGenerationId ?? "").localeCompare(b.pluginGenerationId ?? "")
  );
}

interface Slot {
  entries: RegisteredSlotContribution[];
  listeners: Set<() => void>;
}

const emptySlot: readonly RegisteredSlotContribution[] = [];

function notify(slot: Slot): void {
  for (const listener of slot.listeners) listener();
}

export class SlotRegistry {
  readonly #slots = new Map<SlotName, Slot>();
  #activeSessionId: string | null = null;
  #sessionEpoch = 1;

  #slot(name: SlotName): Slot {
    let slot = this.#slots.get(name);
    if (!slot) {
      slot = {entries: [], listeners: new Set()};
      this.#slots.set(name, slot);
    }
    return slot;
  }

  subscribe(name: SlotName, listener: () => void): () => void {
    const {listeners} = this.#slot(name);
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  }

  contributionsFor(name: SlotName): readonly RegisteredSlotContribution[] {
    return this.#slots.get(name)?.entries ?? emptySlot;
  }

  get activeSessionId(): string | null {
    return this.#activeSessionId;
  }

  setActiveSession(sessionId: string | null): void {
    if (this.#activeSessionId !== sessionId) {
      this.#activeSessionId = sessionId;
      this.#sessionEpoch += 1;
    }
  }

  register(contribution: RegisteredSlotContribution): () => void {
    const normalized: RegisteredSlotContribution = {
      ...contribution,
      pluginGenerationId: contribution.pluginGenerationId ?? contribution.pluginId,
    };
    const target = this.#slot(normalized.slot);
    let movedFrom: Slot | undefined;
    const next = target.entries.slice();
    for (const slot of this.#slots.values()) {
      const index = slot.entries.findIndex(c => c.pluginGenerationId === normalized.pluginGenerationId && c.id === normalized.id);
      if (index < 0) continue;
      if (slot === target) next.splice(index, 1);
      else {
        slot.entries = slot.entries.toSpliced(index, 1);
        movedFrom = slot;
      }
      break;
    }
    next.push(normalized);
    target.entries = next.sort(compareContributions);
    if (movedFrom) notify(movedFrom);
    notify(target);
    return () => {
      const index = target.entries.indexOf(normalized);
      if (index < 0) return;
      target.entries = target.entries.toSpliced(index, 1);
      notify(target);
    };
  }

  forGeneration(pluginGenerationId: string, pluginId: string): SlotRegistrar {
    return {
      register: contribution =>
        this.register({
          ...contribution,
          pluginId,
          pluginGenerationId,
        }),
    };
  }

  discardGeneration(pluginGenerationId: string): void {
    const changed: Slot[] = [];
    for (const slot of this.#slots.values()) {
      if (!slot.entries.some(c => c.pluginGenerationId === pluginGenerationId)) continue;
      slot.entries = slot.entries.filter(c => c.pluginGenerationId !== pluginGenerationId);
      changed.push(slot);
    }
    for (const slot of changed) notify(slot);
  }

  /**
   * Mounts one slot contribution inside an isolated error boundary and binds a session-scoped
   * action validity guard so stale callbacks after unmount or session switch become inert no-ops.
   */
  mountContribution(
    contribution: RegisteredSlotContribution,
    container: HTMLElement,
    instanceId: string,
    props?: Record<string, unknown>,
    scope: "session" | "root" = "session",
  ): () => void {
    const capturedEpoch = this.#sessionEpoch;
    let disposed = false;
    let cleanup: void | (() => void);

    const context: SlotRenderContext = {
      sessionId: scope === "root" ? null : this.#activeSessionId,
      instanceId,
      isActionValid: () => !disposed && (scope === "root" || this.#sessionEpoch === capturedEpoch),
      props,
    };

    try {
      cleanup = contribution.render(container, context);
    } catch (err) {
      container.replaceChildren();
      const doc = container.ownerDocument ?? document;
      const fallback = doc.createElement("div");
      fallback.className = "rsi-slot-error";
      fallback.setAttribute("role", "status");
      fallback.textContent = t("slot.unavailable", { plugin: contribution.pluginId });
      fallback.dataset.error = String(err instanceof Error ? err.message : err);
      container.appendChild(fallback);
    }

    return () => {
      if (disposed) return;
      disposed = true;
      if (typeof cleanup === "function") {
        try {
          cleanup();
        } catch {
          // Isolate plugin unmount errors from workbench lifecycle.
        }
      }
      container.replaceChildren();
    };
  }
}
