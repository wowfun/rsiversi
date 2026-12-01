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

export type SlotRenderer = (container: HTMLElement, context: SlotRenderContext) => void | (() => void);

export interface RegisteredSlotContribution {
  id: string;
  slot: SlotName;
  pluginId: string;
  order: number;
  title?: string;
  render: SlotRenderer;
}

export class SlotRegistry {
  readonly #store = createStore<RegisteredSlotContribution[]>([]);
  #activeSessionId: string | null = null;
  #sessionEpoch = 1;

  get store() {
    return this.#store;
  }

  setActiveSession(sessionId: string | null): void {
    if (this.#activeSessionId !== sessionId) {
      this.#activeSessionId = sessionId;
      this.#sessionEpoch += 1;
    }
  }

  register(contribution: RegisteredSlotContribution): () => void {
    this.#store.setState(prev => {
      const filtered = prev.filter(c => c.id !== contribution.id);
      return [...filtered, contribution].sort(
        (a, b) => a.order - b.order || a.id.localeCompare(b.id),
      );
    });
    return () => {
      this.#store.setState(prev => prev.filter(c => c.id !== contribution.id));
    };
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
      const fallback = document.createElement("div");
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
