import type { SlotOutletController, SlotRegistry } from "../kernel/slots.ts";
import { mountPluginConfig } from "./plugin-detail.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { pluginControls } from "./plugin-configuration.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { marketCall, type Selection, type SelectionAction, type Installation, type Review, type Package,
  type Source, type Listing, type Operation } from "../models/package-market.ts";
import { icon } from "../primitives/icon.ts";

export async function reviewPackage(panel:HTMLElement, mux:MuxClient, signal:AbortSignal,
    item:Package, listing?:Pick<Listing,"id"|"source">, previous?:string|null,
    scope = listing ? "market.scope" : "market.unselect"):Promise<Package|Review|undefined> {
  const plan = listing ? await marketCall<Review>(mux,"review",{listing:listing.id,name:item.name},signal) : undefined;
  const cancelReview = () => {
    if (plan) void marketCall(mux,"cancel",{operation_id:plan.operation_id}).catch(()=>{});
  };
  if (signal.aborted || !panel.isConnected) {cancelReview();return;}
  const {element,button} = pluginControls(panel.ownerDocument);
  const action = t(!listing ? "market.remove" : previous ? "market.replace" : "market.install");
  const dialog = element("dialog", "", "rsi-market-review");
  const heading = element("h2", t("market.review", {action,name:item.name}));
  heading.id = "rsi-market-review-title";
  dialog.setAttribute("aria-labelledby",heading.id);
  const facts = element("dl");
  function fact(label:string,value:string,dependency?:string) {
    facts.append(element("dt",dependency ? t(label,{name:dependency}) : t(label)),element("dd",value,
      label === "market.url" || label === "market.name" ? "" : "rsi-market-digest"));
  }
  if (listing) {
    fact("market.name",listing.source.name);
    fact("market.url",listing.source.url);
    fact("market.key",listing.source.public_key);
  }
  if (previous) fact("market.existing",previous);
  fact("market.manifest",item.digest);
  for (const [dependency,digest] of Object.entries(plan?.dependency_closure_digests ?? {})) {
    fact("market.dependency",digest,dependency);
  }
  const actions = element("footer");
  const close = () => dialog.close();
  const cancel = button(t("common.cancel"),close);
  const confirm = button(action,()=>dialog.close("confirm"),listing ? "rsi-btn-primary" : "rsi-btn-danger");
  confirm.dataset.action = "confirm-card";
  actions.append(cancel,confirm);
  dialog.append(heading,facts,element("p",t(scope)),actions);
  panel.append(dialog);
  signal.addEventListener("abort",close,{once:true});
  dialog.showModal();
  cancel.focus();
  return new Promise(resolve=>{
    dialog.addEventListener("close",()=>{
      signal.removeEventListener("abort",close);
      const accepted = !signal.aborted && dialog.returnValue === "confirm";
      if (!accepted) cancelReview();
      dialog.remove();
      resolve(accepted ? plan ?? item : undefined);
    },{once:true});
  });
}

export function mountPackageMarket(
  panel: HTMLElement,
  mux: MuxClient,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
) {
  const doc = panel.ownerDocument;
  const lifetime = new AbortController();
  let state: Selection | undefined;

  function call<T>(operation: Operation, body: object) {
    return marketCall<T>(mux,operation,body,lifetime.signal);
  }
  const {element, button} = pluginControls(doc);
  const catalog = element("div", "", "rsi-discover-inner");
  const header = element("div", "", "rsi-market-header");
  header.hidden = true;
  const title = element("h2");
  const refresh = button("", () => void request("status", {}));
  const notice = element("p", "", "rsi-market-notice");
  notice.setAttribute("role", "status");
  notice.tabIndex = -1;
  header.append(title, refresh);
  const controls = element("fieldset", "", "rsi-market");
  controls.hidden = true;
  const source = element("details");
  const summary = element("summary");
  const intro = element("div", "", "rsi-discover-empty");
  intro.hidden = true;
  const introIconWrap = element("span", "", "rsi-discover-empty-icon");
  introIconWrap.append(icon(doc, "plugin-artwork-default"));
  const introTitle = element("h2");
  const introText = element("p", "", "rsi-muted-note");
  const introAddLabel = element("span");
  function showSource() {
    intro.hidden = true;
    header.hidden = source.hidden = false;
    source.open = true;
    syncActions();
  }
  const introAddBtn = button("", () => {
    showSource();
    summary.focus();
  }, "rsi-btn rsi-btn-primary");
  introAddBtn.append(icon(doc, "plus-sm"), introAddLabel);
  intro.append(introIconWrap, introTitle, introText, introAddBtn);
  const saved = element("div", "", "rsi-market-saved");
  const form = element("form");
  const hint = element("p", "", "rsi-muted-note");
  function field(name: keyof Source) {
    const label = element("label");
    const caption = element("span");
    const input = element("input", "", "rsi-input");
    input.name = name;
    input.required = true;
    input.autocomplete = "off";
    input.spellcheck = false;
    input.autocapitalize = "off";
    label.append(caption, input);
    form.append(label);
    return { caption, input };
  }
  const name = field("name");
  const url = field("url");
  url.input.type = "url";
  const key = field("public_key");
  const submit = element("button", "", "rsi-btn rsi-btn-primary");
  submit.type = "submit";
  const remember = element("input");
  remember.type = "checkbox";
  const saveLabel = element("label", "", "rsi-market-save");
  const saveText = element("span");
  saveLabel.append(remember, saveText);
  form.append(hint, saveLabel, submit);
  const actions = element("div", "", "rsi-inline-row");
  source.append(summary, actions, saved, form);
  const extra = handles["plugins.add.actions"]?.mountOutlet(actions, {
    visible:false,
    props:valid => ({
      onDismiss() {
        if (!valid()) return;
        source.open = false;
        syncActions();
        summary.focus();
      },
    }),
    focusOnRemoval:() => summary.focus(),
  });
  let guide: SlotOutletController | undefined;
  function clearGuide() {
    if (!guide) return;
    guide.dispose();
    guide.element.remove();
    guide = undefined;
  }
  function syncActions() {
    if (panel.hidden || catalog.hidden) {
      pendingBundle = undefined;
      clearGuide();
    }
    extra?.show(source.open && !panel.hidden && !catalog.hidden && !controls.hidden);
  }
  source.addEventListener("toggle", syncActions, {signal:lifetime.signal});
  form.addEventListener("submit", event => {
    event.preventDefault();
    void request("discover", {
      source: {name: name.input.value.trim(), url: url.input.value.trim(), public_key: key.input.value.trim().toLowerCase()},
      save_version: remember.checked ? state!.sources_version : undefined,
    });
  }, {signal:lifetime.signal});

  const search = element("input", "", "rsi-input");
  search.type = "search";
  const offers = element("fieldset", "", "rsi-market-offers");
  const progress = element("div", "", "rsi-market-progress");
  const message = element("span");
  message.setAttribute("aria-live", "polite");
  const cancelInstall = button("", () => void cancelOperation());
  progress.append(message, cancelInstall);
  progress.hidden = true;
  const empty = element("p", "", "rsi-muted-note");
  const listed = new Set<string>();
  const more = button("", () => void request("status", { after: state!.installed.at(-1)!.name }));
  controls.append(intro, source, search, offers, empty, more);
  catalog.append(header, notice, progress, controls);
  panel.append(catalog);

  let pendingBundle: string | undefined;
  let closeConfig: (() => void) | undefined;
  let releaseConfig: (() => void) | undefined;
  function configure(name: string, trigger: HTMLButtonElement) {
    const scroll = panel.scrollTop;
    const detail = element("div", "", "rsi-plugin-detail");
    const back = button(t("plugins.backToTab", {name:t("plugins.discover")}), () => {
      releaseConfig?.();
      releaseConfig = closeConfig = undefined;
      detail.remove();
      catalog.hidden = false;
      syncActions();
      panel.scrollTop = scroll;
      (trigger.isConnected ? trigger : search).focus();
    }, "rsi-btn-ghost");
    closeConfig = () => back.click();
    catalog.hidden = true;
    syncActions();
    panel.append(detail);
    releaseConfig = mountPluginConfig(detail, slots, handles,
      {kind:"bundle", pkg:{name, installed:true}}, back, t("plugins.installed"));
  }

  const owner = handles["plugins.bundle.config"];
  let configs = slots.contributionsFor("plugins.bundle.config");
  function syncConfig(actions: HTMLElement, name: string, existing?: Element | null) {
    if (configs.some(item => item.key === name)) {
      if (existing) return;
      const action = button(t("plugins.configure"), () => configure(name, action));
      action.dataset.configurePackage = name;
      action.setAttribute("aria-label", t("plugins.configureInstance", {name}));
      actions.prepend(action);
    } else if (existing) {
      if (doc.activeElement === existing) search.focus();
      existing.remove();
    }
  }

  const stopConfigs = slots.subscribe("plugins.bundle.config", () => {
    configs = slots.contributionsFor("plugins.bundle.config");
    for (const node of offers.querySelectorAll<HTMLElement>("[data-installed]")) {
      syncConfig(node, node.dataset.installed!, node.querySelector("[data-configure-package]"));
    }
  });

  function showGuide(packageName: string) {
    const owner = handles["plugins.bundle.activation"];
    if (!owner || panel.hidden || !slots.contributionsFor(owner.name).some(item => item.key === packageName)) return;
    const host = element("div");
    notice.after(host);
    guide = owner.mountOutlet(host, {
      visible:false, entryKey:packageName,
      props:valid => ({
        packageName,
        onDismiss() {
          if (!valid()) return;
          clearGuide();
          notice.focus();
        },
        onOpenDetails() {
          if (!valid()) return;
          clearGuide();
          const row = offers.querySelector<HTMLElement>(`[data-package="${CSS.escape(packageName)}"]`);
          if (!row) return notice.focus();
          if (row.hidden) {
            search.value = "";
            filter(0);
          }
          const action = row.querySelector<HTMLButtonElement>("[data-configure-package]");
          if (action) action.click();
          else {
            row.tabIndex = -1;
            row.focus();
          }
        },
      }),
      onSelection(view, hadFocus) {
        if (!view) clearGuide();
        if (hadFocus) notice.focus();
      },
    });
    guide.show(true);
  }

  function drawSources(selection: Selection) {
    saved.replaceChildren();
    function row(entry: Source, isDefault: boolean) {
      const line = element("div");
      const use = button(isDefault ? t("market.default", {name: entry.name}) : entry.name,
        () => void request("discover", {source: entry}));
      use.append(element("small", entry.url));
      line.append(use);
      if (!isDefault) {
        const forget = button(t("market.forget"), () => void request("forget-source", {
          source_id: entry.name, version: selection.sources_version,
        }));
        forget.setAttribute("aria-label", t("market.forgetName", {name:entry.name}));
        line.append(forget);
      }
      saved.append(line);
    }
    if (selection.default_source) row(selection.default_source, true);
    for (const entry of selection.sources ?? []) row(entry, false);
  }

  async function review(item: Package, listing?:Listing, previous?:string|null) {
    try {
      const approved = await reviewPackage(panel,mux,lifetime.signal,item,listing,previous);
      if (!approved || lifetime.signal.aborted) return;
      if ("operation_id" in approved) void install(approved);
      else void request("remove",approved);
    } catch (error) {
      if (!lifetime.signal.aborted) failure(error);
    }
  }

  function row(item: Package, installed: string | null, listing?: Listing) {
    const node = element("div", "", "rsi-card-header");
    node.dataset.package = item.name;
    const actions = element("div", "", "rsi-inline-row");
    if (installed) {
      if (owner) {
        actions.dataset.installed = item.name;
        if (configs.length) syncConfig(actions, item.name);
      }
      actions.append(element("span", t("plugins.installed"), "rsi-pill is-ok"));
      actions.append(button(t("market.remove"), () => review({name: item.name, digest: installed})));
    }
    if (listing && installed !== item.digest) {
      actions.append(button(t(installed ? "market.replace" : "market.install"), () => review(item, listing, installed)));
    }
    node.append(element("strong", item.name), actions);
    return node;
  }

  function filter(from: number) {
    const query = search.value.trim().toLowerCase();
    const rows = offers.children;
    let first: HTMLElement | undefined;
    for (let i = from; i < rows.length; i++) {
      const entry = rows[i] as HTMLElement;
      const hide = !!query && !entry.dataset.package!.includes(query);
      if (entry.hidden !== hide) entry.hidden = hide;
      if (!hide) first ??= entry;
    }
    if (!from) {
      search.hidden = !rows.length;
      empty.textContent = t(rows.length ? "market.noMatches" : state?.listing ? "market.incompatible" : "market.empty");
    }
    if (!from || first) empty.hidden = !!first || !intro.hidden;
    return first;
  }
  search.addEventListener("input", () => filter(0), {signal:lifetime.signal});

  function draw(selection: Selection) {
    const listing = selection.listing;
    const isEmptySources = !(listing || selection.default_source || selection.sources?.length || selection.installed.length);
    intro.hidden = !isEmptySources || source.open;
    header.hidden = source.hidden = !intro.hidden;
    drawSources(selection);
    summary.textContent = listing ? t("market.active", { name: listing.source.name }) : t("market.source");
    offers.replaceChildren();
    listed.clear();
    if (listing) {
      for (const item of listing.packages) {
        listed.add(item.name);
        offers.append(row(item, item.selected, listing));
      }
    }
    appendPackages(selection.installed);
    filter(0);
    more.hidden = !selection.more;
  }

  function appendPackages(items: Package[]) {
    for (const item of items) {
      if (!listed.has(item.name)) offers.append(row(item, item.digest));
    }
  }

  let operationId: string | undefined;
  let stopConnection: (() => void) | undefined;

  function showProgress(item?: Installation) {
    operationId = item?.operation_id;
    progress.hidden = !item;
    offers.disabled = !!item;
    if (!item) {
      stopConnection?.();
      stopConnection = undefined;
      return;
    }
    message.textContent = t("market.progress." + item.phase, {name: item.name, source: item.source_id});
    cancelInstall.disabled = item.phase !== "installing";
  }

  async function cancelOperation() {
    const id = operationId;
    cancelInstall.disabled = true;
    try {
      const item = await call<Installation | null>("cancel", {operation_id:id});
      if (id !== operationId || lifetime.signal.aborted) return;
      if (item && active(item)) showProgress(item);
      else if (!item) cancelInstall.disabled = false;
    } catch (error) {
      if (id !== operationId || lifetime.signal.aborted) return;
      failure(error, true);
      cancelInstall.disabled = false;
    }
  }

  function active(item: Installation) {
    return item.phase === "installing" || item.phase === "publishing" || item.phase === "cancelling";
  }

  function reconnect(id: string) {
    notice.textContent = t("market.unknown");
    stopConnection?.();
    stopConnection = mux.onStatusChange(connected => {
      if (connected && id === operationId) {
        stopConnection?.();
        stopConnection = undefined;
        void follow(id);
      }
    });
  }

  // The install call normally returns the selection directly. Only clients
  // joining an existing install or losing the reply need a status waiter.
  async function follow(id: string, phase?: Installation["phase"]) {
    try {
      while (operationId === id && !lifetime.signal.aborted) {
        const item = await call<Installation | null>("operation-status", {operation_id:id, wait_while:phase});
        if (id !== operationId || lifetime.signal.aborted) return;
        if (item && active(item)) {
          showProgress(item);
          phase = item.phase;
          continue;
        }
        showProgress();
        if (!item) {
          notice.textContent = t("market.unknown");
          return;
        }
        if (item.phase === "installed") {
          await request("status", {}, true);
          if (!lifetime.signal.aborted) installed(item.name);
        } else {
          notice.textContent = item.failure ? t("market." + item.failure.kind, item.failure) : t("market.cancelled");
        }
      }
    } catch (error) {
      if (id !== operationId || lifetime.signal.aborted) return;
      if (!mux.connected) reconnect(id);
      else {
        showProgress();
        failure(error, true);
      }
    }
  }

  function installed(name: string) {
    notice.textContent = t("market.installed", {name});
    notice.focus();
    showGuide(name);
  }

  async function install(plan: Review) {
    clearGuide();
    notice.textContent = "";
    const {operation_id, name, source_id} = plan;
    showProgress({operation_id, name, source_id, phase:"installing"});
    try {
      const selection = await call<Selection>("install", plan);
      if (lifetime.signal.aborted) return;
      showProgress();
      state = selection;
      draw(selection);
      installed(name);
    } catch (error) {
      if (lifetime.signal.aborted) return;
      if (error instanceof MuxCallError && error.kind === "outcome_unknown") {
        if (mux.connected) void follow(operation_id);
        else reconnect(operation_id);
        return;
      }
      showProgress();
      failure(error, true);
    }
  }

  function failure(error: unknown, mutation = false, focus = true) {
    const rejection = error instanceof MuxCallError ? error : undefined;
    const detail = rejection?.detail as Record<string, string> | undefined;
    if (detail?.code === "unauthorized" || rejection?.kind === "unauthorized") {
      header.hidden = controls.hidden = true;
      showProgress();
      syncActions();
      notice.textContent = t("market.owner");
    } else if (rejection?.kind === "domain" && detail?.kind) {
      notice.textContent = t("market." + detail.kind, detail);
      controls.disabled = detail.kind === "selection_changed" || detail.kind === "sources_changed";
      if (detail.kind === "source_changed") source.open = true;
    } else {
      notice.textContent = t(mutation ? "market.unknown" : "market.failed");
    }
    if (focus) notice.focus();
  }

  async function request(action: SelectionAction, body: object, initial = false) {
    clearGuide();
    const read = action === "status";
    const append = read && "after" in body;
    refresh.disabled = controls.disabled = true;
    notice.textContent = t({ status: "plugin.state.loading", discover: "market.verifying",
      "forget-source":"plugin.state.loading", remove: "market.removing" }[action]);
    try {
      const selection = await call<Selection>(action, body);
      if (lifetime.signal.aborted) return;
      notice.textContent = "";
      controls.hidden = false;
      controls.disabled = refresh.disabled = false;
      if (append && state) {
        state.installed.push(...selection.installed);
        state.more = selection.more;
        const next = offers.childElementCount;
        appendPackages(selection.installed);
        more.hidden = !selection.more;
        const added = filter(next)?.querySelector("button");
        if (!initial) (added ?? (selection.more ? more : refresh)).focus();
        return;
      }
      state = selection;
      if (read || action === "discover" || action === "forget-source") {
        const value = selection.listing?.source ?? selection.default_source;
        name.input.value = value?.name ?? "";
        url.input.value = value?.url ?? "";
        key.input.value = value?.public_key ?? "";
        remember.checked = false;
        source.open = action === "forget-source" || (!selection.listing && !!(selection.default_source || selection.sources?.length));
      }
      if (action === "discover") search.value = "";
      draw(selection);
      const op = selection.operation;
      if (op && active(op) && op.operation_id !== operationId) {
        showProgress(op);
        void follow(op.operation_id, op.phase);
      }
      if (action === "remove") {
        notice.textContent = t("market.removed", { name: (body as Package).name });
        notice.focus();
      } else if (action === "discover") {
        (search.hidden ? summary : search).focus();
      } else if (action === "forget-source") summary.focus();
      else if (!initial) (intro.hidden ? refresh : introAddBtn).focus();
    } catch (error) {
      if (lifetime.signal.aborted) return;
      header.hidden = false;
      refresh.disabled = false;
      failure(error, !read, !initial);
    }
  }

  function labels() {
    title.textContent = t("market.title");
    introTitle.textContent = t("market.intro");
    introText.textContent = t("market.about");
    introAddLabel.textContent = t("market.add");
    controls.setAttribute("aria-label", title.textContent);
    refresh.textContent = t("tasks.refresh");
    name.caption.textContent = t("market.name");
    url.caption.textContent = t("market.url");
    key.caption.textContent = t("market.key");
    hint.textContent = t("market.hint");
    saveText.textContent = t("market.remember");
    cancelInstall.textContent = t("market.cancelInstall");
    offers.setAttribute("aria-label", t("market.title"));
    submit.textContent = t("market.discover");
    search.placeholder = t("market.search");
    search.setAttribute("aria-label", search.placeholder);
    more.textContent = t("market.more");
    if (state) draw(state);
  }
  labels();
  const stop = localeStore.subscribe(labels);
  const ready = request("status", {}, true);
  return {
    syncActions,
    async openBundle(packageName: string, signal?: AbortSignal) {
      closeConfig?.();
      pendingBundle = packageName;
      if (!state) await ready;
      while (state && !signal?.aborted && pendingBundle === packageName && !lifetime.signal.aborted) {
        const entry = offers.querySelector<HTMLElement>('[data-package="' + CSS.escape(packageName) + '"]');
        const action = entry?.querySelector<HTMLButtonElement>("[data-configure-package]");
        if (entry && action) {
          if (entry.hidden) {
            search.value = "";
            filter(0);
          }
          action.click();
          return;
        }
        const after = state.installed.at(-1)?.name;
        if (!state.more || !after || packageName <= after || refresh.disabled) break;
        await request("status", {after}, true);
        if (after === state.installed.at(-1)?.name) break;
      }
    },
    async openSourceForm() {
      if (!state) await ready;
      if (lifetime.signal.aborted || panel.hidden || controls.hidden) return;
      closeConfig?.();
      showSource();
      name.input.focus();
    },
    dispose() {
      lifetime.abort();
      stopConnection?.();
      clearGuide();
      stopConfigs();
      releaseConfig?.();
      extra?.dispose();
      stop();
    },
  };
}
