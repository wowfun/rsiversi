/**
 * Minimal external store compatible with React 18/19 `useSyncExternalStore`
 * and zero-overhead Vanilla DOM subscriptions.
 */
export type Listener = () => void;
export type Unsubscribe = () => void;

export interface ReadableStore<S> {
  getSnapshot(): S;
  subscribe(listener: Listener): Unsubscribe;
}

export class Store<S> implements ReadableStore<S> {
  #state: S;
  readonly #listeners = new Set<Listener>();

  constructor(initial: S) {
    this.#state = initial;
  }

  getSnapshot = (): S => this.#state;

  setState = (updater: S | ((prev: S) => S)): void => {
    const next = typeof updater === "function" ? (updater as (prev: S) => S)(this.#state) : updater;
    if (Object.is(next, this.#state)) return;
    this.#state = next;
    for (const listener of this.#listeners) {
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
