export function lazyView<T>(load: () => Promise<T>) {
  let ready: T | undefined;
  let pending: Promise<T> | undefined;
  return (mount: (module: T) => void, failed: () => void, loading?: () => void) => {
    function place(module: T) {
      try { mount(module); }
      catch { failed(); }
    }
    if (ready !== undefined) return place(ready);
    loading?.();
    pending ??= load().then(module => ready = module).finally(() => { pending = undefined; });
    void pending.then(place, failed);
  };
}
