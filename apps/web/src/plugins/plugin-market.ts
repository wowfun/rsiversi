import type { SlotOutletController, SlotRegistry } from "../kernel/slots.ts";
import { mountPluginConfig } from "./plugin-detail.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";
import { pluginControls } from "./plugin-configuration.ts";
import { localeStore, t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import { CONFIG_API } from "../models/setup-store.ts";
import { icon } from "../primitives/icon.ts";

interface Source { name: string; url: string; public_key: string }
interface Package { name: string; digest: string }
interface Offer extends Package { selected: string | null }
interface Listing { id: string; source: Source; packages: Offer[] }
interface Selection { installed: Package[]; more: boolean; listing: Listing | null; default_source: Source | null }
type Operation = "status" | "discover" | "install" | "remove";

export function mountPackageMarket(
  panel: HTMLElement,
  mux: MuxClient,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
) {
  const doc = panel.ownerDocument;
  const lifetime = new AbortController();
  let state: Selection | undefined;

  const {element, button} = pluginControls(doc);
  const catalog = element("div");
  const header = element("div", "", "rsi-market-header");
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
  const intro = element("div", "", "rsi-market-intro");
  intro.hidden = true;
  const introTitle = element("h2");
  const introText = element("p", "", "rsi-muted-note");
  intro.append(icon(doc, "apps-add"), introTitle, introText);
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
  form.append(hint, submit);
  const actions = element("div", "", "rsi-inline-row");
  source.append(summary, actions, form);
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
    if (panel.hidden || catalog.hidden) clearGuide();
    extra?.show(source.open && !panel.hidden && !catalog.hidden && !controls.hidden);
  }
  source.addEventListener("toggle", syncActions, {signal:lifetime.signal});
  form.addEventListener("submit", event => {
    event.preventDefault();
    void request("discover", {
      name: name.input.value.trim(), url: url.input.value.trim(), public_key: key.input.value.trim().toLowerCase(),
    });
  }, {signal:lifetime.signal});

  const search = element("input", "", "rsi-input");
  search.type = "search";
  const offers = element("div");
  const empty = element("p", "", "rsi-muted-note");
  const listed = new Set<string>();
  const more = button("", () => void request("status", { after: state!.installed.at(-1)!.name }));
  controls.append(intro, source, search, offers, empty, more);
  catalog.append(header, notice, controls);
  panel.append(catalog);

  let releaseConfig: (() => void) | undefined;
  function configure(name: string, trigger: HTMLButtonElement) {
    const scroll = panel.scrollTop;
    const detail = element("div", "", "rsi-plugin-detail");
    const back = button(t("plugins.backToTab", {name:t("plugins.discover")}), () => {
      releaseConfig?.();
      releaseConfig = undefined;
      detail.remove();
      catalog.hidden = false;
      syncActions();
      panel.scrollTop = scroll;
      (trigger.isConnected ? trigger : search).focus();
    }, "rsi-btn-ghost");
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

  function review(item: Package, listing?: Listing, previous?: string | null) {
    const action = t(!listing ? "market.remove" : previous ? "market.replace" : "market.install");
    const dialog = element("dialog", "", "rsi-market-review");
    const heading = element("h2", t("market.review", { action, name: item.name }));
    heading.id = "rsi-market-review-title";
    dialog.setAttribute("aria-labelledby", heading.id);
    const facts = element("dl");
    function fact(label: string, value: string) {
      facts.append(element("dt", t(label)), element("dd", value));
    }
    if (listing) {
      fact("market.name", listing.source.name);
      fact("market.url", listing.source.url);
      fact("market.key", listing.source.public_key);
    }
    if (previous) fact("market.existing", previous);
    fact("market.manifest", item.digest);
    const actions = element("footer");
    const cancel = button(t("common.cancel"), () => dialog.close());
    const confirm = button(action, () => {
      dialog.close();
      if (listing) void request("install", { listing: listing.id, name: item.name });
      else void request("remove", item);
    }, listing ? "rsi-btn-primary" : "rsi-btn-danger");
    actions.append(cancel, confirm);
    dialog.append(heading, facts, element("p", t(listing ? "market.scope" : "market.unselect")), actions);
    dialog.addEventListener("close", () => dialog.remove(), { once: true });
    panel.append(dialog);
    dialog.showModal();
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
    intro.hidden = !!(listing || selection.default_source || selection.installed.length);
    summary.textContent = listing ? t("market.active", { name: listing.source.name })
      : t(intro.hidden ? "market.source" : "market.add");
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

  async function request(operation: Operation, body: { name?: string; after?: string; listing?: string; url?: string; public_key?: string }, initial = false) {
    clearGuide();
    const read = operation === "status";
    const append = read && "after" in body;
    refresh.disabled = controls.disabled = true;
    notice.textContent = t({ status: "plugin.state.loading", discover: "market.verifying",
      install: "market.installing", remove: "market.removing" }[operation]);
    const path = `/api/v2/${CONFIG_API}/package-market/${operation}/1/${read ? "read" : "mutation"}`;
    try {
      const selection = await mux.call<Selection>(path, body, lifetime.signal);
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
        (added ?? (selection.more ? more : refresh)).focus();
        return;
      }
      state = selection;
      if (read || operation === "discover") {
        const value = selection.listing?.source ?? selection.default_source;
        name.input.value = value?.name ?? "";
        url.input.value = value?.url ?? "";
        key.input.value = value?.public_key ?? "";
        source.open = !selection.listing && !!selection.default_source;
      }
      if (operation === "discover") search.value = "";
      draw(selection);
      if (operation === "install" || operation === "remove") {
        notice.textContent = t(operation === "install" ? "market.installed" : "market.removed", { name: body.name! });
        notice.focus();
        if (operation === "install") showGuide(body.name!);
      } else if (operation === "discover") {
        (search.hidden ? summary : search).focus();
      } else if (!initial) (intro.hidden ? refresh : summary).focus();
    } catch (error) {
      if (lifetime.signal.aborted) return;
      refresh.disabled = false;
      const failure = error instanceof MuxCallError ? error : undefined;
      const detail = failure?.detail as Record<string, string> | undefined;
      if (detail?.code === "unauthorized") {
        refresh.hidden = controls.hidden = true;
        syncActions();
        notice.textContent = t("market.owner");
      } else if (failure?.kind === "domain" && detail?.kind) {
        notice.textContent = t("market." + detail.kind, detail);
        controls.disabled = detail.kind === "selection_changed";
        if (detail.kind === "source_changed") source.open = true;
      } else {
        notice.textContent = t(read ? "market.failed" : "market.unknown");
      }
      if (!initial) notice.focus();
    }
  }

  function labels() {
    title.textContent = t("market.title");
    introTitle.textContent = t("market.intro");
    introText.textContent = t("market.about");
    controls.setAttribute("aria-label", title.textContent);
    refresh.textContent = t("tasks.refresh");
    name.caption.textContent = t("market.name");
    url.caption.textContent = t("market.url");
    key.caption.textContent = t("market.key");
    hint.textContent = t("market.hint");
    submit.textContent = t("market.discover");
    search.placeholder = t("market.search");
    search.setAttribute("aria-label", search.placeholder);
    more.textContent = t("market.more");
    if (state) draw(state);
  }
  labels();
  const stop = localeStore.subscribe(labels);
  void request("status", {}, true);
  return {
    syncActions,
    dispose() {
      lifetime.abort();
      clearGuide();
      stopConfigs();
      releaseConfig?.();
      extra?.dispose();
      stop();
    },
  };
}
