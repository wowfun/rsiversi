import { createStore } from "./store.ts";

export type SlotName =
  | "sidebar.brand.mark"
  | "sidebar.brand.name"
  | "conversation.hero.brand.mark"
  | "conversation.turn.renderer"
  | "conversation.composer.toolbar"
  | "sidebar.right.tab"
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

function contributionKey(c: RegisteredSlotContribution): string {
  return `${c.pluginGenerationId ?? c.pluginId}\0${c.id}`;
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

export class SlotRegistry {
  readonly #store = createStore<RegisteredSlotContribution[]>([]);
  #activeSessionId: string | null = null;
  #sessionEpoch = 1;

  get store() {
    return this.#store;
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
    const key = contributionKey(normalized);
    this.#store.setState(prev => {
      const filtered = prev.filter(c => contributionKey(c) !== key);
      return [...filtered, normalized].sort(compareContributions);
    });
    return () => {
      this.#store.setState(prev => prev.filter(c => contributionKey(c) !== key));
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
    this.#store.setState(prev => {
      const next = prev.filter(c => c.pluginGenerationId !== pluginGenerationId);
      return next.length === prev.length ? prev : next;
    });
  }

  contributionsFor(slot: SlotName): RegisteredSlotContribution[] {
    return this.#store.getSnapshot().filter(c => c.slot === slot);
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
  ): () => void {
    const capturedEpoch = this.#sessionEpoch;
    const capturedSession = this.#activeSessionId;
    let disposed = false;
    let cleanup: void | (() => void);

    const context: SlotRenderContext = {
      sessionId: capturedSession,
      instanceId,
      isActionValid: () =>
        !disposed &&
        this.#sessionEpoch === capturedEpoch &&
        this.#activeSessionId === capturedSession,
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
      fallback.textContent = `Plugin view unavailable (${contribution.pluginId})`;
      fallback.dataset.error = String(err instanceof Error ? err.message : err);
      container.appendChild(fallback);
    }

    return () => {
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
