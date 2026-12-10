import { t } from "./i18n.ts";
import {
  ALL_SLOT_CATALOG,
  CLIENT_FACTORY_CATALOG,
  type FactoryName,
  type SlotKind,
  type SlotName,
  type SlotScope,
  type SlotSpec,
} from "./slot-catalog.ts";

export {
  ALL_SLOT_CATALOG,
  CLIENT_FACTORY_CATALOG,
  CLIENT_SLOT_CATALOG,
  NATIVE_SURFACE_SLOT_CATALOG,
  type ClientSlotName,
  type FactoryName,
  type FactorySpec,
  type NativeSurfaceSlotName,
  type SlotKind,
  type SlotName,
  type SlotScope,
  type SlotSpec,
} from "./slot-catalog.ts";

export class SlotOwnershipError extends Error {
  readonly slotName: SlotName;

  constructor(slotName: SlotName, message: string) {
    super(message);
    this.name = "SlotOwnershipError";
    this.slotName = slotName;
  }
}

export class StaleAuthorizationError extends Error {
  readonly slotName: SlotName;

  constructor(slotName: SlotName, message: string) {
    super(message);
    this.name = "StaleAuthorizationError";
    this.slotName = slotName;
  }
}

export interface SlotRenderContext {
  sessionId: string | null;
  instanceId: string;
  /** Session-scoped action token invalidated immediately on unmount or session switch. */
  isActionValid: () => boolean;
  props?: Record<string, unknown>;
  /** Authorized child slot handles claimed by this contribution's `children` declaration. */
  authorizedSlots?: Partial<Record<SlotName, SlotAuthorityHandle>>;
  /** For `hoc` wrapper layers: mounts the wrapped inner content into `innerHost`. */
  renderChildren?: (innerHost: HTMLElement) => void | (() => void);
}

export type SlotRenderer = (
  container: HTMLElement,
  context: SlotRenderContext,
) => void | (() => void);

export type SlotChainSelector = (context: SlotRenderContext) => boolean;

export type ChildrenDecl = Partial<Record<SlotName, SlotSpec>>;

export interface RegisteredSlotContribution {
  id: string;
  slot: SlotName;
  pluginId: string;
  pluginGenerationId?: string;
  order: number;
  title?: string;
  /** Dispatch key for `keyed` slots or exact-key `hoc` layers (omitted = wildcard for `hoc`). */
  key?: string;
  /** Election predicate for `chain` slots (default: accepts). */
  select?: SlotChainSelector;
  /** Child slots claimed and render-authorized by this contribution. */
  children?: ChildrenDecl;
  render: SlotRenderer;
}

export interface FactoryRenderContext {
  sessionId: string | null;
  instanceId: string;
  isActionValid: () => boolean;
  props?: Record<string, unknown>;
  localSlots?: Record<string, SlotRenderer>;
}

export type FactoryRenderer = (
  container: HTMLElement,
  context: FactoryRenderContext,
) => void | (() => void);

export interface FactoryRegistration {
  pluginId: string;
  pluginGenerationId?: string;
  scope?: SlotScope;
  render: FactoryRenderer;
}

export interface SlotOutletOptions {
  instanceId?: string;
  entryKey?: string;
  only?: string;
  props?: Record<string, unknown>;
  fallback?: Node | (() => Node | null);
  fallbackOnly?: boolean;
  /** Chain kind only: keep fallback permanently mounted and hidden during election. */
  overlay?: boolean;
  /** HOC kind only: innermost content wrapped by live layers. */
  children?: Node | ((innerHost: HTMLElement) => void | (() => void));
  /** Explicit scope override when mounting outside catalog defaults. */
  scope?: SlotScope;
}

export interface SlotOutletController {
  readonly element: HTMLElement;
  update(options?: Partial<SlotOutletOptions>): void;
  show(visible: boolean, nextProps?: Record<string, unknown>): void;
  dispose(): void;
}

export interface SlotAuthorityHandle {
  readonly name: SlotName;
  readonly spec: SlotSpec;
  readonly active: boolean;
  mountOutlet(element: HTMLElement, options?: SlotOutletOptions): SlotOutletController;
  dispose(): void;
}

export type SlotInjectSetup = (registrar: SlotRegistrar) => void | (() => void);

export interface SlotRegistrar {
  register(
    contribution: Omit<RegisteredSlotContribution, "pluginId" | "pluginGenerationId"> & {
      pluginId?: string;
    },
  ): () => void;
  declareSlot(name: SlotName, spec?: SlotSpec): SlotAuthorityHandle;
  inject(name: SlotName, setup: SlotInjectSetup): () => void;
  registerFactory(
    name: FactoryName,
    registration: Omit<FactoryRegistration, "pluginId" | "pluginGenerationId"> & {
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

interface SlotBucket {
  entries: RegisteredSlotContribution[];
  listeners: Set<() => void>;
}

interface SlotDeclarationRecord {
  readonly name: SlotName;
  readonly spec: SlotSpec;
  readonly ownerId: string;
  readonly generationId: string | undefined;
  active: boolean;
  readonly activeInjectCleanups: Set<() => void>;
  readonly mountedOutlets: Set<SlotOutletController>;
}

interface PendingInjectRecord {
  readonly name: SlotName;
  readonly pluginId: string;
  readonly generationId: string | undefined;
  readonly setup: SlotInjectSetup;
  active: boolean;
  currentCleanup: (() => void) | undefined;
}

interface FactoryBucket {
  entry: FactoryRegistration | undefined;
  listeners: Set<() => void>;
}

const emptySlot: readonly RegisteredSlotContribution[] = [];

function notifyBucket(bucket: SlotBucket): void {
  for (const listener of [...bucket.listeners]) listener();
}

function resolveFallbackNode(fallback: Node | (() => Node | null) | undefined): Node | null {
  if (!fallback) return null;
  return typeof fallback === "function" ? fallback() : fallback;
}

function makeErrorPlaceholder(doc: Document, pluginId: string, inline: boolean, err: unknown): HTMLElement {
  const fallback = doc.createElement(inline ? "span" : "div");
  fallback.className = "rsi-slot-error";
  fallback.setAttribute("role", "status");
  fallback.textContent = t("slot.unavailable", { plugin: pluginId });
  fallback.dataset.error = String(err instanceof Error ? err.message : err);
  return fallback;
}

export class SlotRegistry {
  readonly #slots = new Map<SlotName, SlotBucket>();
  readonly #declarations = new Map<SlotName, SlotDeclarationRecord>();
  readonly #injectors = new Map<SlotName, Set<PendingInjectRecord>>();
  readonly #factories = new Map<FactoryName, FactoryBucket>();
  readonly #sessionListeners = new Set<() => void>();
  #activeSessionId: string | null = null;
  #sessionEpoch = 1;

  #slot(name: SlotName): SlotBucket {
    let bucket = this.#slots.get(name);
    if (!bucket) {
      bucket = { entries: [], listeners: new Set() };
      this.#slots.set(name, bucket);
    }
    return bucket;
  }

  #factoryBucket(name: FactoryName): FactoryBucket {
    let bucket = this.#factories.get(name);
    if (!bucket) {
      bucket = { entry: undefined, listeners: new Set() };
      this.#factories.set(name, bucket);
    }
    return bucket;
  }

  specFor(name: SlotName): SlotSpec {
    return this.#declarations.get(name)?.spec ?? ALL_SLOT_CATALOG[name];
  }

  isDeclared(name: SlotName): boolean {
    return this.#declarations.get(name)?.active === true;
  }

  subscribe(name: SlotName, listener: () => void): () => void {
    const { listeners } = this.#slot(name);
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  }

  subscribeSession(listener: () => void): () => void {
    this.#sessionListeners.add(listener);
    return () => {
      this.#sessionListeners.delete(listener);
    };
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
      for (const listener of [...this.#sessionListeners]) {
        listener();
      }
    }
  }

  /**
   * Claim exclusive render ownership for `name`. Throws `SlotOwnershipError`
   * if another active owner already declared `name`.
   */
  declareSlot(
    name: SlotName,
    spec: SlotSpec = ALL_SLOT_CATALOG[name],
    ownerId = "workbench",
    generationId?: string,
  ): SlotAuthorityHandle {
    const existing = this.#declarations.get(name);
    if (existing && existing.active) {
      throw new SlotOwnershipError(
        name,
        `Slot "${name}" is already claimed by owner "${existing.ownerId}"`,
      );
    }
    const record: SlotDeclarationRecord = {
      name,
      spec,
      ownerId,
      generationId,
      active: true,
      activeInjectCleanups: new Set(),
      mountedOutlets: new Set(),
    };
    this.#declarations.set(name, record);

    const waiters = this.#injectors.get(name);
    if (waiters) {
      for (const waiter of [...waiters]) {
        if (waiter.active && record.active) {
          this.#runInjector(waiter, record);
        }
      }
    }

    const handle: SlotAuthorityHandle = {
      name,
      spec,
      get active() {
        return record.active;
      },
      mountOutlet: (element: HTMLElement, options?: SlotOutletOptions): SlotOutletController => {
        if (!record.active) {
          throw new StaleAuthorizationError(
            name,
            `Owner "${ownerId}" authorization for slot "${name}" has been disposed`,
          );
        }
        const outlet = this.#createOutlet(element, name, record.spec, options);
        record.mountedOutlets.add(outlet);
        const rawDispose = outlet.dispose.bind(outlet);
        const wrapped: SlotOutletController = {
          element: outlet.element,
          update(next) {
            if (!record.active) {
              throw new StaleAuthorizationError(
                name,
                `Owner "${ownerId}" authorization for slot "${name}" has been disposed`,
              );
            }
            outlet.update(next);
          },
          show(visible, nextProps) {
            if (visible && !record.active) {
              throw new StaleAuthorizationError(
                name,
                `Owner "${ownerId}" authorization for slot "${name}" has been disposed`,
              );
            }
            outlet.show(visible, nextProps);
          },
          dispose() {
            record.mountedOutlets.delete(wrapped);
            rawDispose();
          },
        };
        record.mountedOutlets.delete(outlet);
        record.mountedOutlets.add(wrapped);
        return wrapped;
      },
      dispose: () => {
        this.#disposeDeclaration(record);
      },
    };
    return handle;
  }

  #disposeDeclaration(record: SlotDeclarationRecord): void {
    if (!record.active) return;
    record.active = false;
    if (this.#declarations.get(record.name) === record) {
      this.#declarations.delete(record.name);
    }
    for (const outlet of [...record.mountedOutlets]) {
      outlet.dispose();
    }
    record.mountedOutlets.clear();
    for (const cleanup of [...record.activeInjectCleanups]) {
      try {
        cleanup();
      } catch {
        // Isolate injector teardown errors.
      }
    }
    record.activeInjectCleanups.clear();
  }

  /**
   * Declaration-lifetime waiting: executes `setup` immediately if `name` is
   * declared, or waits until declared. Disposes automatically when either the
   * target declaration or caller disposer/generation ends, and re-runs if
   * re-declared while the contributor remains live.
   */
  inject(
    name: SlotName,
    setup: SlotInjectSetup,
    pluginId = "core",
    generationId?: string,
  ): () => void {
    const record: PendingInjectRecord = {
      name,
      pluginId,
      generationId,
      setup,
      active: true,
      currentCleanup: undefined,
    };
    let set = this.#injectors.get(name);
    if (!set) {
      set = new Set();
      this.#injectors.set(name, set);
    }
    set.add(record);

    const activeDecl = this.#declarations.get(name);
    if (activeDecl?.active) {
      this.#runInjector(record, activeDecl);
    }

    return () => {
      if (!record.active) return;
      record.active = false;
      set?.delete(record);
      if (set && set.size === 0) this.#injectors.delete(name);
      const cleanup = record.currentCleanup;
      record.currentCleanup = undefined;
      cleanup?.();
    };
  }

  #runInjector(waiter: PendingInjectRecord, declaration: SlotDeclarationRecord): void {
    if (!waiter.active || !declaration.active) return;
    waiter.currentCleanup?.();
    waiter.currentCleanup = undefined;

    const scopedDisposers: (() => void)[] = [];
    const baseRegistrar = waiter.generationId
      ? this.forGeneration(waiter.generationId, waiter.pluginId)
      : this.#unscopedRegistrar(waiter.pluginId);
    const trackingRegistrar: SlotRegistrar = {
      register: contrib => {
        const d = baseRegistrar.register(contrib);
        scopedDisposers.push(d);
        return d;
      },
      declareSlot: (slotName, spec) => {
        const h = baseRegistrar.declareSlot(slotName, spec);
        scopedDisposers.push(() => h.dispose());
        return h;
      },
      inject: (slotName, nested) => {
        const d = baseRegistrar.inject(slotName, nested);
        scopedDisposers.push(d);
        return d;
      },
      registerFactory: (factoryName, reg) => {
        const d = baseRegistrar.registerFactory(factoryName, reg);
        scopedDisposers.push(d);
        return d;
      },
    };

    let cleaned = false;
    const teardown = () => {
      if (cleaned) return;
      cleaned = true;
      declaration.activeInjectCleanups.delete(teardown);
      if (waiter.currentCleanup === teardown) waiter.currentCleanup = undefined;
      for (let i = scopedDisposers.length - 1; i >= 0; i -= 1) {
        try {
          scopedDisposers[i]!();
        } catch {
          // Isolate injector cleanup errors.
        }
      }
      scopedDisposers.length = 0;
    };

    try {
      const userCleanup = waiter.setup(trackingRegistrar);
      if (typeof userCleanup === "function") {
        scopedDisposers.push(userCleanup);
      }
      if (!waiter.active || !declaration.active) {
        teardown();
        return;
      }
      waiter.currentCleanup = teardown;
      declaration.activeInjectCleanups.add(teardown);
    } catch {
      teardown();
    }
  }

  register(contribution: RegisteredSlotContribution): () => void {
    const normalized: RegisteredSlotContribution = {
      ...contribution,
      pluginGenerationId: contribution.pluginGenerationId ?? contribution.pluginId,
    };
    const target = this.#slot(normalized.slot);
    let movedFrom: SlotBucket | undefined;
    const next = target.entries.slice();
    for (const slot of this.#slots.values()) {
      const index = slot.entries.findIndex(
        c => c.pluginGenerationId === normalized.pluginGenerationId && c.id === normalized.id,
      );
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
    if (movedFrom) notifyBucket(movedFrom);
    notifyBucket(target);
    return () => {
      const index = target.entries.indexOf(normalized);
      if (index < 0) return;
      target.entries = target.entries.toSpliced(index, 1);
      notifyBucket(target);
    };
  }

  #unscopedRegistrar(pluginId: string): SlotRegistrar {
    return {
      register: contribution =>
        this.register({
          ...contribution,
          pluginId: contribution.pluginId ?? pluginId,
        }),
      declareSlot: (name, spec) => this.declareSlot(name, spec, pluginId),
      inject: (name, setup) => this.inject(name, setup, pluginId),
      registerFactory: (name, registration) =>
        this.registerFactory(name, {
          ...registration,
          pluginId: registration.pluginId ?? pluginId,
        }),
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
      declareSlot: (name, spec) =>
        this.declareSlot(name, spec, pluginId, pluginGenerationId),
      inject: (name, setup) =>
        this.inject(name, setup, pluginId, pluginGenerationId),
      registerFactory: (name, registration) =>
        this.registerFactory(name, {
          ...registration,
          pluginId,
          pluginGenerationId,
        }),
    };
  }

  discardGeneration(pluginGenerationId: string): void {
    const changed: SlotBucket[] = [];
    for (const slot of this.#slots.values()) {
      if (!slot.entries.some(c => c.pluginGenerationId === pluginGenerationId)) continue;
      slot.entries = slot.entries.filter(c => c.pluginGenerationId !== pluginGenerationId);
      changed.push(slot);
    }
    for (const slot of changed) notifyBucket(slot);

    for (const decl of [...this.#declarations.values()]) {
      if (decl.generationId === pluginGenerationId) {
        this.#disposeDeclaration(decl);
      }
    }

    for (const [name, waiters] of [...this.#injectors.entries()]) {
      for (const waiter of [...waiters]) {
        if (waiter.generationId === pluginGenerationId) {
          waiter.active = false;
          waiters.delete(waiter);
          const cleanup = waiter.currentCleanup;
          waiter.currentCleanup = undefined;
          cleanup?.();
        }
      }
      if (waiters.size === 0) this.#injectors.delete(name);
    }

    for (const bucket of this.#factories.values()) {
      if (bucket.entry?.pluginGenerationId === pluginGenerationId) {
        bucket.entry = undefined;
        for (const listener of [...bucket.listeners]) listener();
      }
    }
  }

  registerFactory(name: FactoryName, registration: FactoryRegistration): () => void {
    const normalized: FactoryRegistration = {
      ...registration,
      scope: registration.scope ?? CLIENT_FACTORY_CATALOG[name].scope,
      pluginGenerationId: registration.pluginGenerationId ?? registration.pluginId,
    };
    const bucket = this.#factoryBucket(name);
    bucket.entry = normalized;
    for (const listener of [...bucket.listeners]) listener();
    return () => {
      if (bucket.entry !== normalized) return;
      bucket.entry = undefined;
      for (const listener of [...bucket.listeners]) listener();
    };
  }

  hasFactory(name: FactoryName): boolean {
    return this.#factories.get(name)?.entry !== undefined;
  }

  subscribeFactory(name: FactoryName, listener: () => void): () => void {
    const bucket = this.#factoryBucket(name);
    bucket.listeners.add(listener);
    return () => {
      bucket.listeners.delete(listener);
    };
  }

  mountFactory(
    name: FactoryName,
    container: HTMLElement,
    props?: Record<string, unknown>,
    localSlots?: Record<string, SlotRenderer>,
    instanceId = `factory:${name}`,
  ): () => void {
    const registration = this.#factories.get(name)?.entry;
    if (!registration) {
      container.replaceChildren();
      return () => {};
    }
    const scope = registration.scope ?? CLIENT_FACTORY_CATALOG[name].scope;
    if (scope === "session" && this.#activeSessionId === null) {
      container.replaceChildren();
      return () => {};
    }
    const capturedEpoch = this.#sessionEpoch;
    let disposed = false;
    let cleanup: void | (() => void);
    const context: FactoryRenderContext = {
      sessionId: scope === "root" ? null : this.#activeSessionId,
      instanceId,
      isActionValid: () => !disposed && (scope === "root" || this.#sessionEpoch === capturedEpoch),
      props,
      localSlots,
    };
    try {
      cleanup = registration.render(container, context);
    } catch (err) {
      container.replaceChildren(
        makeErrorPlaceholder(container.ownerDocument ?? document, registration.pluginId, false, err),
      );
    }
    return () => {
      if (disposed) return;
      disposed = true;
      if (typeof cleanup === "function") {
        try {
          cleanup();
        } catch {
          // Isolate factory unmount errors.
        }
      }
      container.replaceChildren();
    };
  }

  /**
   * Mount an outlet for `name` directly. Throws `SlotOwnershipError` if `name`
   * is currently claimed by an exclusive `declareSlot` owner (use the owner's
   * `SlotAuthorityHandle.mountOutlet` instead).
   */
  mountSlotOutlet(
    element: HTMLElement,
    name: SlotName,
    options?: SlotOutletOptions,
  ): SlotOutletController {
    const claimed = this.#declarations.get(name);
    if (claimed?.active) {
      throw new SlotOwnershipError(
        name,
        `Slot "${name}" is exclusively owned by "${claimed.ownerId}"; render via its SlotAuthorityHandle`,
      );
    }
    return this.#createOutlet(element, name, ALL_SLOT_CATALOG[name], options);
  }

  #createOutlet(
    element: HTMLElement,
    name: SlotName,
    spec: SlotSpec,
    initialOptions?: SlotOutletOptions,
  ): SlotOutletController {
    const doc = element.ownerDocument ?? document;
    const tag = spec.inline ? "span" : "div";
    element.dataset.slot = name;
    element.dataset.slotKind = spec.kind;
    element.dataset.slotScope = initialOptions?.scope ?? spec.scope;

    let opts: SlotOutletOptions = { ...initialOptions };
    let visible = true;
    let disposed = false;
    let unsubSlot: (() => void) | undefined;
    let unsubSession: (() => void) | undefined;

    // For `list` kind: preserve mounted peer hosts across sibling updates.
    const listMounted = new Map<
      RegisteredSlotContribution,
      { host: HTMLElement; dispose: () => void; sessionEpoch: number }
    >();
    // For `single` / `keyed` / `chain` / `hoc`: active teardown callback.
    let singleCleanup: (() => void) | undefined;
    let overlayFallbackHost: HTMLElement | undefined;

    const effectiveScope = (): SlotScope => opts.scope ?? spec.scope;

    const clearAll = () => {
      for (const [, entry] of listMounted) {
        entry.dispose();
        entry.host.remove();
      }
      listMounted.clear();
      if (singleCleanup) {
        const fn = singleCleanup;
        singleCleanup = undefined;
        fn();
      }
      overlayFallbackHost = undefined;
      element.replaceChildren();
    };

    const renderFallback = (target: HTMLElement) => {
      const node = resolveFallbackNode(opts.fallback);
      target.replaceChildren();
      if (node) target.append(node);
    };

    const tryMountSingle = (
      candidates: readonly RegisteredSlotContribution[],
      scope: SlotScope,
      checkSelect: boolean,
    ): { mounted: boolean; cleanup?: () => void; host?: HTMLElement } => {
      for (const item of candidates) {
        const host = doc.createElement(tag);
        const capturedEpoch = this.#sessionEpoch;
        if (checkSelect && item.select) {
          let accepted = false;
          try {
            accepted = Boolean(
              item.select({
                sessionId: scope === "root" ? null : this.#activeSessionId,
                instanceId: opts.instanceId ?? `${name}:${item.pluginId}:${item.id}`,
                isActionValid: () => scope === "root" || this.#sessionEpoch === capturedEpoch,
                props: opts.props,
              }),
            );
          } catch {
            accepted = false;
          }
          if (!accepted) continue;
        }
        const mounted = this.#mountContributionRaw(
          item,
          host,
          opts.instanceId ?? `${name}:${item.pluginId}:${item.id}`,
          opts.props,
          scope,
        );
        if (mounted.ok) {
          return { mounted: true, cleanup: mounted.dispose, host };
        }
        // Crash abdication: discard failed host and try next-lower-priority candidate.
        mounted.dispose();
      }
      return { mounted: false };
    };

    const render = () => {
      if (disposed) return;
      if (!visible) {
        clearAll();
        element.hidden = true;
        return;
      }

      const scope = effectiveScope();
      if (scope === "session" && this.#activeSessionId === null) {
        clearAll();
        element.hidden = true;
        return;
      }

      const entries = this.contributionsFor(name);

      if (spec.kind === "list") {
        const filtered = opts.only ? entries.filter(e => e.id === opts.only) : entries;
        const retained = new Set(filtered);
        for (const [item, prev] of listMounted) {
          if (retained.has(item) && (scope === "root" || prev.sessionEpoch === this.#sessionEpoch)) {
            continue;
          }
          listMounted.delete(item);
          prev.dispose();
          prev.host.remove();
        }
        if (filtered.length === 0) {
          const fb = resolveFallbackNode(opts.fallback);
          element.replaceChildren();
          if (fb) {
            element.append(fb);
            element.hidden = false;
          } else {
            element.hidden = true;
          }
          return;
        }
        element.hidden = false;
        let cursor: ChildNode | null = element.firstChild;
        for (const item of filtered) {
          const prev = listMounted.get(item);
          if (prev) {
            cursor = prev.host.nextSibling;
            continue;
          }
          const host = doc.createElement(tag);
          element.insertBefore(host, cursor);
          const cleanup = this.mountContribution(
            item,
            host,
            opts.instanceId ?? `${name}:${item.pluginId}:${item.id}`,
            opts.props,
            scope,
          );
          listMounted.set(item, { host, dispose: cleanup, sessionEpoch: this.#sessionEpoch });
        }
        return;
      }

      if (spec.kind === "single" || spec.kind === "keyed") {
        if (singleCleanup) {
          singleCleanup();
          singleCleanup = undefined;
        }
        const candidates =
          spec.kind === "keyed"
            ? entries.filter(e => e.key === opts.entryKey)
            : entries;
        const res = tryMountSingle(candidates, scope, false);
        if (res.mounted && res.host && res.cleanup) {
          element.replaceChildren(res.host);
          element.hidden = false;
          singleCleanup = res.cleanup;
        } else {
          renderFallback(element);
          element.hidden = element.childNodes.length === 0;
        }
        return;
      }

      if (spec.kind === "chain") {
        if (opts.overlay) {
          if (!overlayFallbackHost) {
            overlayFallbackHost = doc.createElement(tag);
            overlayFallbackHost.dataset.slotRole = "fallback";
            renderFallback(overlayFallbackHost);
            element.replaceChildren(overlayFallbackHost);
          }
          if (singleCleanup) {
            singleCleanup();
            singleCleanup = undefined;
          }
          // Remove any previous active layer host while keeping overlayFallbackHost mounted!
          for (const child of [...element.childNodes]) {
            if (child !== overlayFallbackHost) child.remove();
          }
          if (opts.fallbackOnly) {
            overlayFallbackHost.hidden = false;
            element.hidden = false;
            return;
          }
          const res = tryMountSingle(entries, scope, true);
          if (res.mounted && res.host && res.cleanup) {
            overlayFallbackHost.hidden = true;
            element.append(res.host);
            singleCleanup = res.cleanup;
          } else {
            overlayFallbackHost.hidden = false;
          }
          element.hidden = false;
          return;
        }

        if (singleCleanup) {
          singleCleanup();
          singleCleanup = undefined;
        }
        if (opts.fallbackOnly) {
          renderFallback(element);
          element.hidden = element.childNodes.length === 0;
          return;
        }
        const res = tryMountSingle(entries, scope, true);
        if (res.mounted && res.host && res.cleanup) {
          element.replaceChildren(res.host);
          element.hidden = false;
          singleCleanup = res.cleanup;
        } else {
          renderFallback(element);
          element.hidden = element.childNodes.length === 0;
        }
        return;
      }

      // `hoc`: wildcard layers + exact-key layers (exact key overrides wildcard for same `id`).
      if (singleCleanup) {
        singleCleanup();
        singleCleanup = undefined;
      }
      const byId = new Map<string, RegisteredSlotContribution>();
      for (const item of entries) {
        const isWildcard = item.key === undefined;
        const isExact = opts.entryKey !== undefined && item.key === opts.entryKey;
        if (!isWildcard && !isExact) continue;
        const existing = byId.get(item.id);
        if (!existing || isExact) {
          byId.set(item.id, item);
        }
      }
      const layers = [...byId.values()].sort(compareContributions);
      const disposers: (() => void)[] = [];

      const renderInnermost = (innerHost: HTMLElement): void => {
        if (typeof opts.children === "function") {
          const c = opts.children(innerHost);
          if (typeof c === "function") disposers.push(c);
        } else if (opts.children) {
          innerHost.replaceChildren(opts.children);
        }
      };

      const renderLayerAt = (index: number, host: HTMLElement): void => {
        if (index >= layers.length) {
          renderInnermost(host);
          return;
        }
        const layer = layers[index]!;
        const capturedEpoch = this.#sessionEpoch;
        const mounted = this.#mountContributionRaw(
          layer,
          host,
          opts.instanceId ?? `${name}:${layer.pluginId}:${layer.id}`,
          opts.props,
          scope,
          innerHost => {
            renderLayerAt(index + 1, innerHost);
          },
        );
        if (mounted.ok) {
          disposers.push(mounted.dispose);
        } else {
          mounted.dispose();
          // Skip broken wrapper layer and continue rendering inner layers/content.
          if (this.#sessionEpoch === capturedEpoch) {
            renderLayerAt(index + 1, host);
          }
        }
      };

      const wrapperRoot = doc.createElement(tag);
      element.replaceChildren(wrapperRoot);
      renderLayerAt(0, wrapperRoot);
      element.hidden = false;
      singleCleanup = () => {
        for (let i = disposers.length - 1; i >= 0; i -= 1) {
          try {
            disposers[i]!();
          } catch {
            // Isolate cleanup errors.
          }
        }
        disposers.length = 0;
      };
    };

    const ensureSubscriptions = () => {
      unsubSlot ??= this.subscribe(name, render);
      if (effectiveScope() !== "root") {
        unsubSession ??= this.subscribeSession(render);
      }
    };

    const stopSubscriptions = () => {
      unsubSlot?.();
      unsubSlot = undefined;
      unsubSession?.();
      unsubSession = undefined;
    };

    ensureSubscriptions();
    render();

    return {
      element,
      update(next) {
        if (disposed) return;
        opts = { ...opts, ...next };
        element.dataset.slotScope = effectiveScope();
        if (visible) {
          ensureSubscriptions();
          render();
        }
      },
      show(nextVisible, nextProps) {
        if (disposed) return;
        if (nextProps !== undefined) opts = { ...opts, props: nextProps };
        visible = nextVisible;
        if (visible) {
          ensureSubscriptions();
          render();
        } else {
          stopSubscriptions();
          clearAll();
          element.hidden = true;
        }
      },
      dispose() {
        if (disposed) return;
        disposed = true;
        stopSubscriptions();
        clearAll();
      },
    };
  }

  #mountContributionRaw(
    contribution: RegisteredSlotContribution,
    container: HTMLElement,
    instanceId: string,
    props?: Record<string, unknown>,
    scope: SlotScope = "session",
    renderChildren?: (innerHost: HTMLElement) => void | (() => void),
  ): { ok: boolean; error?: unknown; dispose: () => void } {
    const capturedEpoch = this.#sessionEpoch;
    let disposed = false;
    let cleanup: void | (() => void);
    const ownedHandles: SlotAuthorityHandle[] = [];
    let authorizedSlots: Partial<Record<SlotName, SlotAuthorityHandle>> | undefined;

    if (contribution.children) {
      authorizedSlots = {};
      try {
        for (const [childName, childSpec] of Object.entries(contribution.children) as [
          SlotName,
          SlotSpec | undefined,
        ][]) {
          if (!childSpec) continue;
          const handle = this.declareSlot(
            childName,
            childSpec,
            `${contribution.pluginId}:${contribution.id}`,
            contribution.pluginGenerationId,
          );
          ownedHandles.push(handle);
          authorizedSlots[childName] = handle;
        }
      } catch (err) {
        for (const h of ownedHandles) h.dispose();
        return { ok: false, error: err, dispose: () => {} };
      }
    }

    const context: SlotRenderContext = {
      sessionId: scope === "root" ? null : this.#activeSessionId,
      instanceId,
      isActionValid: () => !disposed && (scope === "root" || this.#sessionEpoch === capturedEpoch),
      props,
      ...(authorizedSlots ? { authorizedSlots } : {}),
      ...(renderChildren ? { renderChildren } : {}),
    };

    const dispose = () => {
      if (disposed) return;
      disposed = true;
      for (let i = ownedHandles.length - 1; i >= 0; i -= 1) {
        ownedHandles[i]!.dispose();
      }
      ownedHandles.length = 0;
      if (typeof cleanup === "function") {
        try {
          cleanup();
        } catch {
          // Isolate plugin unmount errors from workbench lifecycle.
        }
      }
      container.replaceChildren();
    };

    try {
      cleanup = contribution.render(container, context);
      return { ok: true, dispose };
    } catch (err) {
      for (let i = ownedHandles.length - 1; i >= 0; i -= 1) {
        ownedHandles[i]!.dispose();
      }
      ownedHandles.length = 0;
      return { ok: false, error: err, dispose };
    }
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
    scope: SlotScope = "session",
  ): () => void {
    const mounted = this.#mountContributionRaw(contribution, container, instanceId, props, scope);
    if (!mounted.ok) {
      const doc = container.ownerDocument ?? document;
      const inline = this.specFor(contribution.slot)?.inline === true;
      container.replaceChildren(
        makeErrorPlaceholder(doc, contribution.pluginId, inline, mounted.error),
      );
      return () => {
        container.replaceChildren();
      };
    }
    return mounted.dispose;
  }
}
