/**
 * Flat, zero-React reactive kernel: Store, Signal, Computed, selector-scoped
 * subscriptions, and deterministic MountScope lifecycle disposal.
 */
export type Listener = () => void;
export type Unsubscribe = () => void;
export type EqualityFn<T> = (a: T, b: T) => boolean;

export interface ReadableStore<S> {
  getSnapshot(): S;
  subscribe(listener: Listener): Unsubscribe;
}

export interface ReadableSignalLike<T = unknown> extends ReadableStore<T> {
  readonly version: number;
  get(): T;
}

export class Store<S> implements ReadableStore<S> {
  #state: S;
  #version = 0;
  readonly #listeners = new Set<Listener>();

  constructor(initial: S) {
    this.#state = initial;
  }

  get version(): number {
    return this.#version;
  }

  getSnapshot = (): S => this.#state;

  get = (): S => this.#state;

  setState = (updater: S | ((prev: S) => S)): void => {
    const next = typeof updater === "function" ? (updater as (prev: S) => S)(this.#state) : updater;
    if (Object.is(next, this.#state)) return;
    this.#state = next;
    this.#version += 1;
    for (const listener of [...this.#listeners]) {
      listener();
    }
  };

  subscribe = (listener: Listener): Unsubscribe => {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  };
}

export function createStore<S>(initial: S): Store<S> {
  return new Store(initial);
}

export class Signal<T> implements ReadableSignalLike<T> {
  #value: T;
  #version = 0;
  readonly #listeners = new Set<Listener>();
  readonly #isEqual: EqualityFn<T>;

  constructor(initial: T, isEqual: EqualityFn<T> = Object.is) {
    this.#value = initial;
    this.#isEqual = isEqual;
  }

  get version(): number {
    return this.#version;
  }

  get = (): T => this.#value;

  getSnapshot = (): T => this.#value;

  set = (updater: T | ((prev: T) => T)): void => {
    const next = typeof updater === "function" ? (updater as (prev: T) => T)(this.#value) : updater;
    if (this.#isEqual(next, this.#value)) return;
    this.#value = next;
    this.#version += 1;
    for (const listener of [...this.#listeners]) {
      listener();
    }
  };

  subscribe = (listener: Listener): Unsubscribe => {
    this.#listeners.add(listener);
    return () => {
      this.#listeners.delete(listener);
    };
  };
}

export function createSignal<T>(initial: T, isEqual: EqualityFn<T> = Object.is): Signal<T> {
  return new Signal(initial, isEqual);
}

/**
 * Pull-memoized derived signal that recomputes lazily only when an upstream
 * source version advances and notifies subscribers only when its value changes.
 */
export class Computed<T> implements ReadableSignalLike<T> {
  readonly #sources: readonly ReadableSignalLike[];
  readonly #compute: () => T;
  readonly #isEqual: EqualityFn<T>;
  readonly #listeners = new Set<Listener>();
  #upstreamUnsubscribers: Unsubscribe[] | null = null;
  #sourceVersions: number[];
  #hasValue = false;
  #value!: T;
  #version = 0;

  constructor(
    sources: readonly ReadableSignalLike[],
    compute: () => T,
    isEqual: EqualityFn<T> = Object.is,
  ) {
    this.#sources = sources;
    this.#compute = compute;
    this.#isEqual = isEqual;
    this.#sourceVersions = sources.map(() => -1);
  }

  get version(): number {
    this.#sync();
    return this.#version;
  }

  get = (): T => {
    this.#sync();
    return this.#value;
  };

  getSnapshot = (): T => this.get();

  subscribe = (listener: Listener): Unsubscribe => {
    if (this.#listeners.size === 0) {
      this.#sync();
      this.#upstreamUnsubscribers = this.#sources.map(src =>
        src.subscribe(this.#onUpstreamChanged),
      );
    }
    this.#listeners.add(listener);
    return () => {
      if (!this.#listeners.delete(listener)) return;
      if (this.#listeners.size === 0 && this.#upstreamUnsubscribers !== null) {
        for (const unsub of this.#upstreamUnsubscribers) unsub();
        this.#upstreamUnsubscribers = null;
      }
    };
  };

  #sync(): boolean {
    let stale = !this.#hasValue;
    for (let i = 0; i < this.#sources.length; i += 1) {
      const current = this.#sources[i]!.version;
      if (current !== this.#sourceVersions[i]) {
        stale = true;
        this.#sourceVersions[i] = current;
      }
    }
    if (!stale) return false;
    const next = this.#compute();
    if (!this.#hasValue) {
      this.#value = next;
      this.#hasValue = true;
      this.#version += 1;
      return true;
    }
    if (this.#isEqual(next, this.#value)) return false;
    this.#value = next;
    this.#version += 1;
    return true;
  }

  readonly #onUpstreamChanged = (): void => {
    if (!this.#sync()) return;
    for (const listener of [...this.#listeners]) {
      listener();
    }
  };
}

export function createComputed<T>(
  sources: readonly ReadableSignalLike[],
  compute: () => T,
  isEqual: EqualityFn<T> = Object.is,
): Computed<T> {
  return new Computed(sources, compute, isEqual);
}

/**
 * Selector-scoped view over a ReadableStore that notifies listeners only when
 * `selector(state)` changes according to `isEqual`.
 */
export function selectStore<S, V>(
  store: ReadableStore<S>,
  selector: (state: S) => V,
  isEqual: EqualityFn<V> = Object.is,
): ReadableStore<V> {
  return {
    getSnapshot: () => selector(store.getSnapshot()),
    subscribe: (listener: Listener): Unsubscribe => {
      let last = selector(store.getSnapshot());
      return store.subscribe(() => {
        const next = selector(store.getSnapshot());
        if (isEqual(next, last)) return;
        last = next;
        listener();
      });
    },
  };
}

/**
 * Flat LIFO disposal tree for UI mounts, subscriptions, and nested child scopes.
 */
export class MountScope {
  readonly #disposers: (() => void)[] = [];
  readonly #children = new Set<MountScope>();
  readonly #parent: MountScope | undefined;
  #disposed = false;

  constructor(parent?: MountScope) {
    this.#parent = parent;
    if (parent) {
      if (parent.disposed) {
        this.#disposed = true;
      } else {
        parent.#children.add(this);
      }
    }
  }

  get disposed(): boolean {
    return this.#disposed;
  }

  onDispose(fn: () => void): Unsubscribe {
    if (this.#disposed) {
      try {
        fn();
      } catch {
        // Isolate cleanup errors during late registration on a disposed scope.
      }
      return () => {};
    }
    this.#disposers.push(fn);
    let active = true;
    return () => {
      if (!active) return;
      active = false;
      const idx = this.#disposers.lastIndexOf(fn);
      if (idx >= 0) this.#disposers.splice(idx, 1);
    };
  }

  child(): MountScope {
    return new MountScope(this);
  }

  bind<S, V>(
    store: ReadableStore<S>,
    selector: (state: S) => V,
    apply: (value: V) => void,
    isEqual: EqualityFn<V> = Object.is,
  ): void {
    if (this.#disposed) return;
    let current = selector(store.getSnapshot());
    apply(current);
    const unsub = store.subscribe(() => {
      if (this.#disposed) return;
      const next = selector(store.getSnapshot());
      if (isEqual(next, current)) return;
      current = next;
      apply(current);
    });
    this.onDispose(unsub);
  }

  dispose(): void {
    if (this.#disposed) return;
    this.#disposed = true;
    if (this.#parent) this.#parent.#children.delete(this);
    const children = [...this.#children];
    this.#children.clear();
    for (let i = children.length - 1; i >= 0; i -= 1) {
      children[i]!.dispose();
    }
    const disposers = this.#disposers.splice(0);
    for (let i = disposers.length - 1; i >= 0; i -= 1) {
      try {
        disposers[i]!();
      } catch {
        // Isolate individual disposer failures so remaining cleanups still run.
      }
    }
  }
}

export function createMountScope(parent?: MountScope): MountScope {
  return new MountScope(parent);
}
