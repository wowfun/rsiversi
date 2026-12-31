import type { WorkbenchIcon } from "../primitives/icon.ts";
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

interface RenderContext {
  sessionId: string | null;
  instanceId: string;
  /** Session-scoped action token invalidated immediately on unmount or session switch. */
  isActionValid: () => boolean;
  props?: Record<string, unknown>;
}

export interface SlotRenderContext extends RenderContext {
  /** Authorized child slot handles claimed by this contribution's `children` declaration. */
  authorizedSlots?: Partial<Record<SlotName, SlotAuthorityHandle>>;
  /** A wrapper names the host for the next layer to mount after it returns. */
  renderChildren?: (innerHost: HTMLElement) => void;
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
  titleKey?: string;
  icon?: WorkbenchIcon;
  /** Dispatch key for `keyed` slots or exact-key `hoc` layers (omitted = wildcard for `hoc`). */
  key?: string;
  /** Election predicate for `chain` slots (default: accepts). */
  select?: SlotChainSelector;
  /** Child slots claimed and render-authorized by this contribution. */
  children?: ChildrenDecl;
  render: SlotRenderer;
}

export interface FactoryRenderContext extends RenderContext {
  localSlots?: Record<string, SlotRenderer>;
}

export type FactoryRenderer = (
  container: HTMLElement,
  context: FactoryRenderContext,
) => void | (() => void);

interface FactoryMountOptions {
  localSlots?: FactoryRenderContext["localSlots"];
  instanceId?: string;
  focusOnRemoval?(): void;
  releaseContent?(): void;
  requiredContent?: HTMLElement;
}

export interface FactoryRegistration {
  pluginId: string;
  pluginGenerationId?: string;
  scope?: SlotScope;
  render: FactoryRenderer;
}

export interface SlotOutletOptions {
  visible?: boolean;
  instanceId?: string;
  entryKey?: string;
  only?: string;
  props?: Record<string, unknown> | ((isActionValid: () => boolean) => Record<string, unknown>);
  fallback?: Node | (() => Node | null);
  mountFallback?(host: HTMLElement): (() => void) | undefined;
  onSelection?(outlet: HTMLElement | null, hadFocus: boolean): void;
  fallbackOnly?: boolean;
  focusOnRemoval?(): void;
  /** Keep a single or chain fallback mounted while a contribution covers it. */
  overlay?: boolean;
  /** HOC kind only: innermost content wrapped by live layers. */
  children?: Node | ((innerHost: HTMLElement) => void | (() => void));
  /** Explicit scope override when mounting outside catalog defaults. */
  scope?: SlotScope;
}

export interface SlotOutletController {
  readonly element: HTMLElement;
  update(options?: Partial<SlotOutletOptions>): void;
  show(visible: boolean, nextProps?: SlotOutletOptions["props"]): void;
  rejectCurrent(): void;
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

function compareAsciiIds(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0;
}

function compareContributions(
  a: RegisteredSlotContribution,
  b: RegisteredSlotContribution,
): number {
  return (
    a.order - b.order ||
    compareAsciiIds(a.pluginId, b.pluginId) ||
    compareAsciiIds(a.id, b.id) ||
    compareAsciiIds(a.pluginGenerationId ?? "", b.pluginGenerationId ?? "")
  );
}

function insertContribution(items: RegisteredSlotContribution[], entry: RegisteredSlotContribution) {
  let index = items.length;
  if (index && compareContributions(items[index - 1]!, entry) > 0) {
    // Insert after equal peers, matching a stable sort of the appended entry.
    let end = index - 1;
    index = 0;
    while (index < end) {
      const mid = Math.floor((index + end) / 2);
      if (compareContributions(items[mid]!, entry) <= 0) index = mid + 1;
      else end = mid;
    }
  }
  return items.toSpliced(index, 0, entry);
}

interface SlotBucket {
  entries: RegisteredSlotContribution[];
  listeners: Set<() => void>;
}

interface ObservedOutlet {
  dispose(): void;
  onEntries(): void;
  onSession(): void;
}

/** Bind subscriptions to the registry. A mount closure can keep its entire first occurrence alive. */
class SlotOutlets {
  readonly visible = new Set<ObservedOutlet>();
  private stopEntries?: () => void;
  private stopSession?: () => void;

  private readonly registry: SlotRegistry;
  private readonly subscribe: (update: () => void) => () => void;

  constructor(registry: SlotRegistry, subscribe: (update: () => void) => () => void) {
    this.registry = registry;
    this.subscribe = subscribe;
  }

  private notify(event: "onEntries" | "onSession") {
    // A renderer can add or retire a peer synchronously. New peers already read the current snapshot.
    if (this.visible.size === 1) {
      for (const outlet of this.visible) return outlet[event]();
    }
    for (const outlet of [...this.visible]) outlet[event]();
  }

  show(outlet: ObservedOutlet, scope: SlotScope) {
    this.visible.add(outlet);
    this.stopEntries ??= this.subscribe(() => this.notify("onEntries"));
    if (scope !== "root") this.stopSession ??= this.registry.subscribeSession(() => this.notify("onSession"));
  }

  hide(outlet: ObservedOutlet) {
    if (!this.visible.delete(outlet) || this.visible.size) return;
    this.stopEntries?.();
    this.stopSession?.();
    this.stopEntries = this.stopSession = undefined;
  }
}

interface SlotDeclarationRecord {
  readonly name: SlotName;
  readonly spec: SlotSpec;
  readonly ownerId: string;
  readonly generationId: string | undefined;
  active: boolean;
  readonly activeInjectCleanups: Set<() => void>;
  outlets?: SlotOutlets;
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
  entry?: FactoryRegistration;
  outlets?: SlotOutlets;
  listeners: Set<() => void>;
}

const inactiveAction = () => false;
const emptySlot: readonly RegisteredSlotContribution[] = [];

function notifyBucket({listeners}: SlotBucket | FactoryBucket): void {
  if (listeners.size < 2) {
    for (const listener of listeners) return listener();
  } else for (const listener of [...listeners]) listener();
}

// A renderer or its cleanup can synchronously change the registry. Collect
// the current disposers before reconciling the latest state.
export function createSlotRefresh(render: (pending: () => boolean) => void) {
  let rendering = false;
  let pending = false;
  const changed = () => pending;
  return () => {
    pending = true;
    if (rendering) return;
    rendering = true;
    try {
      while (pending) {
        pending = false;
        render(changed);
      }
    } finally {
      rendering = false;
    }
  };
}

function wrapperLayers(entries: readonly RegisteredSlotContribution[], key?: string) {
  if (entries.length < 2) {
    const only = entries[0];
    return only?.key === undefined || only.key === key ? entries : emptySlot;
  }
  // Exact keys override wildcard layers with the same id.
  const byId = new Map<string, RegisteredSlotContribution>();
  for (const item of entries) {
    if (item.key === undefined ? !byId.has(item.id) : item.key === key) byId.set(item.id, item);
  }
  return [...byId.values()].sort(compareContributions);
}

function placeChild(host: HTMLElement, child: Node) {
  if (child.parentNode === host) return;
  const doc = host.ownerDocument;
  const active = child.isConnected ? doc.activeElement : null;
  const focus = active && child.contains(active) && active instanceof HTMLElement ? active : null;
  // Even an atomic move can keep the editor focused while collapsing its DOM selection.
  const selection = focus?.isContentEditable ? doc.getSelection() : null;
  const anchor = selection?.anchorNode;
  const end = selection?.focusNode;
  const anchorOffset = selection?.anchorOffset ?? 0;
  const focusOffset = selection?.focusOffset ?? 0;
  if (child.isConnected && host.isConnected && host.moveBefore) {
    host.moveBefore(child, null);
  } else {
    host.append(child);
    focus?.focus({ preventScroll: true });
  }
  if (selection && anchor && end && focus?.contains(anchor) && focus.contains(end)) {
    selection.setBaseAndExtent(anchor, anchorOffset, end, focusOffset);
  }
}

function renderFallback(target: HTMLElement, fallback: SlotOutletOptions["fallback"]) {
  const node = typeof fallback === "function" ? fallback() : fallback ?? null;
  if (node === target.firstChild && !node?.nextSibling) return;
  if (node) target.replaceChildren(node);
  else target.replaceChildren();
}

function hideIfEmpty(element: HTMLElement) {
  const empty = !element.firstChild;
  if (element.hidden !== empty) element.hidden = empty;
}

function showUnavailable(container: HTMLElement, pluginId: string, inline = false) {
  const doc = container.ownerDocument;
  const fallback = doc.createElement(inline ? "span" : "div");
  fallback.className = "rsi-slot-error";
  fallback.setAttribute("role", "status");
  fallback.textContent = t("slot.unavailable", { plugin: pluginId });
  container.replaceChildren(fallback);
  return () => fallback.remove();
}

/** Reconcile visible entries by registration identity, preserving the DOM and focus of retained peers. */
export function createSlotListRenderer<Owner>(
  element: HTMLElement,
  tag: "span" | "div",
  mount: (item: RegisteredSlotContribution, host: HTMLElement, owner: Owner) => () => void,
  keepSiblings = false,
) {
  type Row = {item: RegisteredSlotContribution; host: HTMLElement; dispose(): void};
  let mounted: Row[] | undefined;
  let displayed: Owner | undefined;
  return (owner: Owner | undefined, items: readonly RegisteredSlotContribution[] = emptySlot,
      focusOnRemoval?: (element: HTMLElement) => void) => {
    const sameOwner = displayed === owner;
    displayed = owner;
    const next = items.length && owner !== undefined ? new Array<Row>(items.length) : undefined;
    if (mounted) {
      // Filtering preserves registry order. Match the two sorted lists once before mounting replacements.
      let i = 0;
      for (const row of mounted) {
        if (sameOwner && next) {
          while (i < items.length && compareContributions(items[i]!, row.item) < 0) i++;
          if (items[i] === row.item) {
            next[i++] = row;
            continue;
          }
        }
        const recover = sameOwner && focusOnRemoval && row.host.contains(element.ownerDocument.activeElement);
        row.dispose();
        row.host.remove();
        if (recover) focusOnRemoval(element);
      }
    } else if (next && !keepSiblings && element.firstChild) element.replaceChildren();
    mounted = next;
    if (!next || owner === undefined) return;
    if (element.hidden) element.hidden = false;
    let cursor = element.firstChild;
    for (let i = 0; i < items.length; i++) {
      const previous = next[i];
      if (previous) {
        cursor = previous.host.nextSibling;
        continue;
      }
      const item = items[i]!;
      const host = element.ownerDocument.createElement(tag);
      element.insertBefore(host, cursor);
      next[i] = {item, host, dispose: mount(item, host, owner)};
    }
  };
}

export class SlotRegistry {
  readonly #slots = new Map<SlotName, SlotBucket>();
  readonly #registrations = new Map<string, RegisteredSlotContribution | Map<string, RegisteredSlotContribution>>();
  readonly #declarations = new Map<SlotName, SlotDeclarationRecord>();
  readonly #injectors = new Map<SlotName, Set<PendingInjectRecord>>();
  readonly #factories = new Map<FactoryName, FactoryBucket>();
  #defaults?: Readonly<Record<FactoryName, FactoryRenderer>>;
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
      bucket = { listeners: new Set() };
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

    return {
      name,
      spec,
      get active() {
        return record.active;
      },
      mountOutlet: (element, options) => this.#createOutlet(element, name, spec, options, record),
      dispose: () => this.#disposeDeclaration(record),
    };
  }

  #disposeDeclaration(record: SlotDeclarationRecord): void {
    if (!record.active) return;
    record.active = false;
    if (this.#declarations.get(record.name) === record) {
      this.#declarations.delete(record.name);
    }
    if (record.outlets) for (const outlet of record.outlets.visible) outlet.dispose();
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

  #record(generation: string, entry: RegisteredSlotContribution) {
    const current = this.#registrations.get(generation);
    if (current instanceof Map) {
      const previous = current.get(entry.id);
      current.set(entry.id, entry);
      return previous;
    }
    // A single contribution needs no separate ID table.
    if (current && current.id !== entry.id) {
      this.#registrations.set(generation, new Map([[current.id, current], [entry.id, entry]]));
      return;
    }
    this.#registrations.set(generation, entry);
    return current;
  }

  #detach(entry: RegisteredSlotContribution) {
    const slot = this.#slots.get(entry.slot)!;
    slot.entries = slot.entries.toSpliced(slot.entries.indexOf(entry), 1);
    return slot;
  }

  register(contribution: RegisteredSlotContribution): () => void {
    const generation = contribution.pluginGenerationId ?? contribution.pluginId;
    const entry = {...contribution, pluginGenerationId:generation};
    const previous = this.#record(generation, entry);
    const source = previous && this.#detach(previous);
    const target = this.#slot(entry.slot);
    target.entries = insertContribution(target.entries, entry);
    if (source && source !== target) notifyBucket(source);
    notifyBucket(target);
    return () => {
      const current = this.#registrations.get(generation);
      if (current instanceof Map) {
        if (current.get(entry.id) !== entry) return;
        current.delete(entry.id);
        if (!current.size) this.#registrations.delete(generation);
      } else {
        if (current !== entry) return;
        this.#registrations.delete(generation);
      }
      notifyBucket(this.#detach(entry));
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
    const current = this.#registrations.get(pluginGenerationId);
    if (current) this.#registrations.delete(pluginGenerationId);
    if (current instanceof Map) {
      const changed: SlotBucket[] = [];
      for (const slot of this.#slots.values()) {
        if (!slot.entries.some(c => c.pluginGenerationId === pluginGenerationId)) continue;
        slot.entries = slot.entries.filter(c => c.pluginGenerationId !== pluginGenerationId);
        changed.push(slot);
      }
      for (const slot of changed) notifyBucket(slot);
    } else if (current) notifyBucket(this.#detach(current));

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
        notifyBucket(bucket);
      }
    }
  }

  installFactoryDefaults(defaults: Readonly<Record<FactoryName, FactoryRenderer>>): () => void {
    const notify = () => {
      for (const bucket of this.#factories.values()) if (!bucket.entry) notifyBucket(bucket);
    };
    this.#defaults = defaults;
    notify();
    return () => {
      if (this.#defaults !== defaults) return;
      this.#defaults = undefined;
      notify();
    };
  }

  registerFactory(name: FactoryName, registration: FactoryRegistration): () => void {
    const normalized = {
      ...registration,
      pluginGenerationId: registration.pluginGenerationId ?? registration.pluginId,
    };
    const bucket = this.#factoryBucket(name);
    bucket.entry = normalized;
    notifyBucket(bucket);
    return () => {
      if (bucket.entry !== normalized) return;
      bucket.entry = undefined;
      notifyBucket(bucket);
    };
  }

  hasFactory(name: FactoryName): boolean {
    return !!this.#defaults?.[name] || this.hasFactoryOverride(name);
  }

  hasFactoryOverride(name: FactoryName): boolean {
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
    props?: Record<string, unknown> | ((valid: () => boolean, reject?: () => void) => Record<string, unknown>),
    options?: FactoryMountOptions,
  ): () => void {
    const instanceId = options?.instanceId ?? `factory:${name}`;
    const focusOnRemoval = options?.focusOnRemoval;
    const bucket = this.#factoryBucket(name);
    const group = bucket.outlets ??= new SlotOutlets(this, this.subscribeFactory.bind(this, name));
    let failed = false;
    const override = () => failed ? undefined : bucket.entry;
    const scope = () => override()?.scope ?? CLIENT_FACTORY_CATALOG[name].scope;
    let disposed = false;
    let release: (() => void) | undefined;
    const refresh = createSlotRefresh(pending => {
      const active = release && !disposed && focusOnRemoval ? container.ownerDocument.activeElement : null;
      const restore = active && container.contains(active);
      release?.();
      release = undefined;
      if (disposed || pending()) return;
      const registration = override() ?? (this.#defaults && {pluginId:"workbench", render:this.#defaults[name]});
      const current = scope();
      if (!registration || (current === "session" && this.#activeSessionId === null)) {
        if (container.firstChild) container.replaceChildren();
        if (restore) focusOnRemoval?.();
        return;
      }
      const input = typeof props === "function" && override()
        ? (valid: () => boolean) => props(valid, () => {
          if (!valid()) return;
          failed = true;
          group.show(outlet, scope());
          refresh();
        })
        : props;
      release = this.#mountRenderer(registration, container, instanceId, input, current, undefined, options)
        ?? showUnavailable(container, registration.pluginId);
      const required = options?.requiredContent;
      if (required && !container.contains(required)) container.append(required);
      if (restore && !pending() && !disposed) {
        if (container.contains(active)) (active as HTMLElement).focus({preventScroll:true});
        else focusOnRemoval?.();
      }
    });
    const outlet: ObservedOutlet = {
      onEntries() {
        if (disposed) return;
        failed = false;
        group.show(outlet, scope());
        refresh();
      },
      onSession() {
        if (!disposed && scope() !== "root") refresh();
      },
      dispose() {
        if (disposed) return;
        disposed = true;
        group.hide(outlet);
        refresh();
      },
    };
    outlet.onEntries();
    return outlet.dispose;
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
    owner?: SlotDeclarationRecord,
  ): SlotOutletController {
    function requireOwner() {
      if (owner && !owner.active) {
        throw new StaleAuthorizationError(
          name,
          `Owner "${owner.ownerId}" authorization for slot "${name}" has been disposed`,
        );
      }
    }
    requireOwner();
    const doc = element.ownerDocument ?? document;
    const tag = spec.inline ? "span" : "div";
    element.dataset.slot = name;
    element.dataset.slotKind = spec.kind;
    element.dataset.slotScope = initialOptions?.scope ?? spec.scope;

    const opts: SlotOutletOptions = { visible: true, ...initialOptions };
    let disposed = false;
    const bucket = this.#slot(name);
    const group = owner?.outlets ?? new SlotOutlets(this, this.subscribe.bind(this, name));
    if (owner) owner.outlets ??= group;

    let list: ReturnType<typeof createSlotListRenderer<SlotScope>> | undefined;
    let listEpoch: number | undefined;
    // Undefined forces a new election. Null means the fallback is current.
    let winner: RegisteredSlotContribution | null | undefined;
    let rejected: WeakSet<RegisteredSlotContribution> | undefined;
    // For `single` / `keyed` / `chain` / `hoc`: active teardown callback.
    let singleCleanup: (() => void) | undefined;
    let overlayFallbackHost: HTMLElement | undefined;

    const effectiveScope = (): SlotScope => opts.scope ?? spec.scope;

    const choose = (entries: readonly RegisteredSlotContribution[], scope: SlotScope, start: number) => {
      if (spec.kind === "chain" && opts.fallbackOnly) return entries.length;
      let preview: Record<string, unknown> | undefined;
      for (let i = start; i < entries.length; i++) {
        const item = entries[i]!;
        if (rejected?.has(item) || (spec.kind === "keyed" && item.key !== opts.entryKey)) continue;
        if (item === winner || spec.kind !== "chain" || !item.select) return i;
        try {
          if (item.select({
            sessionId: scope === "root" ? null : this.#activeSessionId,
            instanceId: opts.instanceId ?? `${name}:${item.pluginId}:${item.id}`,
            isActionValid: inactiveAction,
            props: typeof opts.props === "function" ? preview ??= opts.props(inactiveAction) : opts.props,
          })) return i;
        } catch {
          // A broken selector declines the slot.
        }
      }
      return entries.length;
    };

    const refresh = createSlotRefresh(pending => {
      const scope = effectiveScope();
      const noSession = scope === "session" && this.#activeSessionId === null;
      const overlay = opts.overlay && (spec.kind === "chain" || spec.kind === "single");
      if (disposed || !opts.visible || (noSession && !opts.mountFallback && !overlay)) {
        const hadFocus = !!(!disposed && opts.onSelection && element.contains(doc.activeElement));
        list?.(undefined);
        list = undefined;
        winner = undefined;
        singleCleanup?.();
        singleCleanup = undefined;
        overlayFallbackHost = undefined;
        if (element.firstChild) element.replaceChildren();
        if (!element.hidden) element.hidden = true;
        if (!disposed) opts.onSelection?.(null, hadFocus);
        return;
      }

      const entries = noSession ? emptySlot : bucket.entries;

      if (spec.kind === "list") {
        const filtered = entries.length && opts.only !== undefined ? entries.filter(e => e.id === opts.only) : entries;
        const epoch = scope === "root" ? 0 : this.#sessionEpoch;
        if (listEpoch !== epoch) list?.(undefined);
        listEpoch = epoch;
        if (filtered.length) {
          list ??= createSlotListRenderer<SlotScope>(element, tag, (item, host, scope) =>
            this.mountContribution(item, host, opts.instanceId ?? `${name}:${item.pluginId}:${item.id}`, opts.props, scope));
          list(scope, filtered, opts.focusOnRemoval);
        } else {
          list?.(scope, emptySlot, opts.focusOnRemoval);
          list = undefined;
          renderFallback(element, opts.fallback);
          hideIfEmpty(element);
        }
        return;
      }

      if (spec.kind !== "hoc") {
        let index = choose(entries, scope, 0);
        if (winner === (entries[index] ?? null)) return;
        const hadFocus = !!(opts.onSelection && element.contains(doc.activeElement));
        singleCleanup?.();
        singleCleanup = undefined;
        winner = undefined;
        if (pending()) return;

        if (overlay) {
          if (!overlayFallbackHost) {
            overlayFallbackHost = doc.createElement(tag);
            overlayFallbackHost.dataset.slotRole = "fallback";
            renderFallback(overlayFallbackHost, opts.fallback);
            element.replaceChildren(overlayFallbackHost);
          }
          overlayFallbackHost.nextSibling?.remove();
        } else {
          overlayFallbackHost = undefined;
        }

        while (index < entries.length) {
          const item = entries[index]!;
          const host = doc.createElement(tag);
          if (overlayFallbackHost) element.append(host);
          else element.replaceChildren(host);
          winner = item;
          singleCleanup = this.#mountRenderer(
            item, host, opts.instanceId ?? `${name}:${item.pluginId}:${item.id}`, opts.props, scope,
          );
          if (singleCleanup) break;
          host.remove();
          winner = undefined;
          (rejected ??= new WeakSet()).add(item);
          if (pending()) return;
          index = choose(entries, scope, index + 1);
        }
        if (!singleCleanup) winner = null;
        if (overlayFallbackHost) {
          if (overlayFallbackHost.hidden !== !!winner) overlayFallbackHost.hidden = !!winner;
        } else if (!singleCleanup) {
          if (opts.mountFallback) {
            if (element.firstChild) element.replaceChildren();
            element.hidden = false;
            singleCleanup = opts.mountFallback(element);
          } else renderFallback(element, opts.fallback);
        }
        hideIfEmpty(element);
        if (!disposed) opts.onSelection?.(winner ? element : null, hadFocus);
        return;
      }

      // Keep the owner's live node connected while retiring wrappers around it.
      const child = typeof opts.children !== "function" ? opts.children : undefined;
      if (singleCleanup && child?.isConnected && element.contains(child)) placeChild(element, child);
      singleCleanup?.();
      singleCleanup = undefined;
      if (element.hidden) element.hidden = false;
      const layers = wrapperLayers(entries, opts.entryKey);
      if (!layers.length && child) {
        if (element.firstChild !== child || child.nextSibling) element.replaceChildren(child);
        return;
      }

      const disposers: (() => void)[] = [];

      const outer = doc.createElement(tag);
      let host: HTMLElement = outer;
      if (child?.parentNode === element) element.append(outer);
      else element.replaceChildren(outer);
      singleCleanup = () => {
        for (const dispose of disposers) {
          try {
            dispose();
          } catch {
            // Isolate cleanup errors.
          }
        }
        outer.remove();
      };

      for (const layer of layers) {
        let inner: HTMLElement | undefined;
        const release = this.#mountRenderer(
          layer,
          host,
          opts.instanceId ?? `${name}:${layer.pluginId}:${layer.id}`,
          opts.props,
          scope,
          target => { inner = target; },
        );
        if (release) {
          disposers.push(release);
          if (!inner) {
            if (child?.parentNode === element) element.replaceChildren(outer);
            return;
          }
          host = inner;
        }
        if (pending()) return;
      }
      if (typeof opts.children === "function") {
        const release = opts.children(host);
        if (release) disposers.push(release);
      } else if (child) {
        if (host.firstChild) host.replaceChildren();
        placeChild(host, child);
      }
    });

    // A notification may have captured this listener just before unsubscribe.
    const onSession = () => {
      if (disposed || !opts.visible || effectiveScope() === "root") return;
      winner = undefined;
      rejected = undefined;
      refresh();
    };
    const onEntries = () => {
      if (disposed || !opts.visible || (effectiveScope() === "session" && this.#activeSessionId === null)) return;
      if (winner !== undefined && opts.focusOnRemoval && element.contains(doc.activeElement)) {
        const entries = bucket.entries;
        if (winner === (entries[choose(entries, effectiveScope(), 0)] ?? null)) return;
        // Focus recovery can synchronously release this host to another owner.
        opts.focusOnRemoval();
        if (disposed || !opts.visible) return;
      }
      refresh();
    };

    const sync = () => {
      winner = undefined;
      rejected = undefined;
      if (opts.visible && !disposed) group.show(outlet, effectiveScope());
      else group.hide(outlet);
      refresh();
    };

    const outlet: ObservedOutlet & SlotOutletController = {
      element, onEntries, onSession,
      rejectCurrent() {
        if (!winner) return;
        (rejected ??= new WeakSet()).add(winner);
        onEntries();
      },
      update(next) {
        requireOwner();
        if (disposed) return;
        const {props, instanceId, scope} = opts;
        Object.assign(opts, next);
        if (props !== opts.props || instanceId !== opts.instanceId || scope !== opts.scope) listEpoch = undefined;
        if (scope !== opts.scope) element.dataset.slotScope = effectiveScope();
        sync();
      },
      show(nextVisible, nextProps) {
        if (nextVisible) requireOwner();
        if (disposed || (nextVisible === opts.visible && (nextProps === undefined || nextProps === opts.props))) return;
        if (nextProps !== undefined && nextProps !== opts.props) {
          listEpoch = undefined;
          opts.props = nextProps;
        }
        opts.visible = nextVisible;
        sync();
      },
      dispose() {
        if (disposed) return;
        disposed = true;
        if (opts.visible) sync();
      },
    };
    sync();
    return outlet;
  }

  #mountRenderer(
    contribution: RegisteredSlotContribution | FactoryRegistration,
    container: HTMLElement,
    instanceId: string,
    props?: SlotOutletOptions["props"],
    scope: SlotScope = "session",
    renderChildren?: SlotRenderContext["renderChildren"],
    factory?: FactoryMountOptions,
  ): (() => void) | undefined {
    const capturedEpoch = this.#sessionEpoch;
    let disposed = false;
    let cleanup: void | (() => void);
    let ownedHandles: SlotAuthorityHandle[] | undefined;
    let authorizedSlots: Partial<Record<SlotName, SlotAuthorityHandle>> | undefined;

    const dispose = () => {
      if (disposed) return;
      disposed = true;
      if (ownedHandles) {
        for (let i = ownedHandles.length - 1; i >= 0; i -= 1) ownedHandles[i]!.dispose();
        ownedHandles = undefined;
      }
      if (typeof cleanup === "function") {
        try {
          cleanup();
        } catch {
          // Isolate plugin unmount errors from workbench lifecycle.
        }
      }
      factory?.releaseContent?.();
      container.replaceChildren();
    };

    try {
      if ("slot" in contribution && contribution.children) {
        ownedHandles = [];
        authorizedSlots = {};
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
      }
      const isActionValid = () => !disposed && (scope === "root" || this.#sessionEpoch === capturedEpoch);
      const context: SlotRenderContext & FactoryRenderContext = {
        sessionId: scope === "root" ? null : this.#activeSessionId,
        instanceId,
        isActionValid,
        props: typeof props === "function" ? props(isActionValid) : props,
      };
      if (authorizedSlots) context.authorizedSlots = authorizedSlots;
      if (renderChildren) context.renderChildren = renderChildren;
      if (factory?.localSlots) context.localSlots = factory.localSlots;
      cleanup = contribution.render(container, context);
      return dispose;
    } catch {
      dispose();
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
    props?: SlotOutletOptions["props"],
    scope: SlotScope = "session",
  ): () => void {
    return this.#mountRenderer(contribution, container, instanceId, props, scope)
      ?? showUnavailable(container, contribution.pluginId, this.specFor(contribution.slot)?.inline);
  }
}
