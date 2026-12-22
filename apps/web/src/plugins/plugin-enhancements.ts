import { showConfirmation } from "../features/composer/confirmation.ts";
import { localeStore, profileApplication, t } from "../kernel/i18n.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type {
  EnhancementCatalogWire,
  EnhancementItemWire,
  LeafPreview,
  SetupController,
} from "../models/setup-store.ts";
import { pluginControls } from "./plugin-configuration.ts";

export interface EnhancementNavCallbacks {
  openProfile(): void;
  openDiscover(): void;
}

const KNOWN_ITEMS = new Set([
  "node-runtime",
  "browser",
  "deploy-check",
  "extension-agent",
  "lsp",
  "program",
  "ssh",
  "web",
  "desktop",
  "ssh-helper",
]);

const KNOWN_REASONS = new Set([
  "profile.read_only",
  "profile.no_user_root",
  "profile.conflict",
  "auth.missing_grant",
  "edition.not_compiled",
  "platform.unsupported",
  "runtime.missing_node_config",
  "leaf.not_in_profile",
  "leaf.disabled_ancestor",
  "leaf.preparation_failed",
  "leaf.source_unavailable",
  "package_market.owner_only",
]);

function itemTitle(id: string): string {
  return KNOWN_ITEMS.has(id) ? t(`enhancements.item.${id}.title`) : id;
}

function itemSummary(id: string): string {
  return KNOWN_ITEMS.has(id) ? t(`enhancements.item.${id}.summary`) : "";
}

function reasonText(code: string): string {
  return KNOWN_REASONS.has(code) ? t(`enhancements.reason.${code}`) : code;
}

function stepText(step: string): string {
  if (step.startsWith("enable_leaf:")) {
    return t("enhancements.step.enable_leaf", { leaf: step.slice("enable_leaf:".length) });
  }
  if (step.startsWith("select_preset:")) {
    return t("enhancements.step.select_preset", { preset: step.slice("select_preset:".length) });
  }
  if (step.startsWith("install_package_cli:")) {
    return t("enhancements.step.install_package_cli", {
      name: step.slice("install_package_cli:".length),
    });
  }
  const key = `enhancements.step.${step}`;
  const translated = t(key);
  return translated === key ? step : translated;
}

function shortDigest(digest: string): string {
  return `sha256:${digest.slice(0, 12)}`;
}

function requiresOsRuntimeDisclosure(id: string, plugin: string): boolean {
  return (
    id === "node-runtime" ||
    plugin === "rsi.node.runtime" ||
    plugin === "rsi.plugin.host"
  );
}

export function mountPluginEnhancements(
  panel: HTMLElement,
  setup: SetupController,
  nav: EnhancementNavCallbacks,
) {
  const doc = panel.ownerDocument;
  const { element, button } = pluginControls(doc);
  const lifetime = new AbortController();
  let requestAbort: AbortController | undefined;

  let catalog: EnhancementCatalogWire | null = null;
  let loading = false;
  let statusMessage: (() => string) | null = null;
  let statusKind: "info" | "error" | "unknown" = "info";
  let activePreview: { itemId: string; preview: LeafPreview; committing: boolean } | null = null;

  const root = element("div", "", "rsi-enhancements");
  root.dataset.section = "official-enhancements";

  const header = element("div", "", "rsi-enhancements-header");
  const titleWrap = element("div", "", "rsi-enhancements-heading");
  const title = element("h2");
  const badges = element("div", "", "rsi-composer-group");
  titleWrap.append(title, badges);
  const refresh = button("", () => void loadCatalog());
  refresh.dataset.action = "refresh-enhancements";
  header.append(titleWrap, refresh);

  const intro = element("p", "", "rsi-muted-note");
  const notice = element("p", "", "rsi-enhancements-notice");
  notice.setAttribute("role", "status");
  notice.hidden = true;

  const ownerNotice = element("p", "", "rsi-muted-note rsi-enhancements-fence");
  ownerNotice.dataset.fence = "package-market-owner-only";
  ownerNotice.hidden = true;

  const list = element("div", "", "rsi-enhancements-list");
  root.append(header, intro, notice, ownerNotice, list);
  panel.replaceChildren(root);

  function setStatus(kind: "info" | "error" | "unknown", message: (() => string) | null) {
    statusKind = kind;
    statusMessage = message;
    renderStatus();
  }

  function renderStatus() {
    if (!statusMessage) {
      notice.hidden = true;
      notice.textContent = "";
      delete notice.dataset.state;
      return;
    }
    notice.hidden = false;
    notice.dataset.state = statusKind;
    notice.textContent = statusMessage();
  }

  function renderBadges() {
    badges.replaceChildren();
    if (!catalog) return;
    badges.append(
      element(
        "span",
        t(`enhancements.edition.${catalog.edition}`),
        catalog.edition === "full" ? "rsi-pill is-ok" : "rsi-pill",
      ),
      element(
        "span",
        catalog.profile_writable && catalog.selected_profile
          ? t("enhancements.profileWritable", { profile: catalog.selected_profile })
          : t("enhancements.profileReadOnly"),
        catalog.profile_writable ? "rsi-pill is-ok" : "rsi-pill",
      ),
    );
    if (catalog.restart_required) {
      badges.append(element("span", t("enhancements.restartRequired"), "rsi-pill is-warn"));
    }
  }

  function renderAvailability(item: EnhancementItemWire): HTMLElement {
    const cell = element("dd", "", "rsi-composer-group");
    const { availability } = item;
    if (!availability.platform_supported) {
      cell.append(element("span", t("enhancements.avail.platformUnsupported"), "rsi-pill"));
    } else if (!availability.compiled) {
      cell.append(element("span", t("enhancements.avail.notCompiled"), "rsi-pill"));
    } else {
      cell.append(element("span", t("enhancements.avail.compiled"), "rsi-pill is-ok"));
    }
    if (availability.requires_node_runtime) {
      cell.append(
        element(
          "span",
          t(
            availability.missing_runtime_config
              ? "enhancements.avail.nodeMissing"
              : "enhancements.avail.nodeReady",
          ),
          availability.missing_runtime_config ? "rsi-pill is-warn" : "rsi-surface-badge",
        ),
      );
    }
    return cell;
  }

  function renderPackage(item: EnhancementItemWire): HTMLElement {
    const cell = element("dd", "", "rsi-enhancement-package");
    if (catalog?.package_authority === "owner_only") {
      cell.append(element("span", t("enhancements.pkg.ownerOnly"), "rsi-muted-note"));
      return cell;
    }
    const pkg = item.package;
    if (!pkg) {
      cell.append(element("span", t("enhancements.pkg.notPackaged"), "rsi-muted-note"));
      return cell;
    }
    const selectedRow = element("div", "", "rsi-composer-group");
    if (pkg.selected_digest) {
      const digestBadge = element("span", shortDigest(pkg.selected_digest), "rsi-surface-badge");
      digestBadge.title = pkg.selected_digest;
      digestBadge.dataset.selectedDigest = pkg.selected_digest;
      selectedRow.append(
        element("span", t("enhancements.pkg.selected")),
        digestBadge,
      );
      if (pkg.provenance?.kind === "signed") {
        const badge = element(
          "span",
          t("enhancements.pkg.signed", {
            repository: pkg.provenance.repository,
            sequence: pkg.provenance.sequence,
          }),
          "rsi-pill is-ok",
        );
        badge.dataset.provenance = "signed";
        selectedRow.append(badge);
      } else if (pkg.provenance?.kind === "local") {
        const badge = element("span", t("enhancements.pkg.local"), "rsi-pill");
        badge.dataset.provenance = "local";
        selectedRow.append(badge);
      }
    } else {
      selectedRow.append(element("span", t("enhancements.pkg.notInstalled"), "rsi-muted-note"));
    }
    cell.append(selectedRow);

    const runningRow = element("div", "", "rsi-composer-group");
    if (pkg.running_digests.length) {
      runningRow.append(element("span", t("enhancements.pkg.running")));
      for (const digest of pkg.running_digests) {
        const runningBadge = element("span", shortDigest(digest), "rsi-surface-badge");
        runningBadge.title = digest;
        runningBadge.dataset.runningDigest = digest;
        runningRow.append(runningBadge);
      }
    } else {
      runningRow.append(element("span", t("enhancements.pkg.notRunning"), "rsi-muted-note"));
    }
    if (pkg.pending_restart) {
      const stale = element("span", t("enhancements.pkg.pendingRestart"), "rsi-pill is-warn");
      stale.dataset.pendingRestart = "true";
      runningRow.append(stale);
    }
    cell.append(runningRow);
    return cell;
  }

  function renderConfiguration(item: EnhancementItemWire): HTMLElement {
    const cell = element("dd", "", "rsi-enhancement-config");
    const cfg = item.configuration;
    const head = element("div", "", "rsi-composer-group");
    head.append(
      element(
        "span",
        t(`enhancements.config.${cfg.status}`),
        cfg.status === "ready" ? "rsi-pill is-ok" : "rsi-pill",
      ),
      element("span", t(`enhancements.mode.${cfg.editable_leaf_mode}`), "rsi-surface-badge"),
    );
    cell.append(head);

    if (cfg.blocking_reasons.length) {
      const reasons = element("ul", "", "rsi-enhancement-reasons");
      for (const code of cfg.blocking_reasons) {
        const li = element("li", reasonText(code));
        li.dataset.blockingReason = code;
        reasons.append(li);
      }
      cell.append(reasons);
    }

    if (cfg.guidance_steps.length && cfg.status !== "ready") {
      const steps = element("ol", "", "rsi-enhancement-steps");
      for (const step of cfg.guidance_steps) {
        const li = element("li", stepText(step));
        li.dataset.guidanceStep = step;
        steps.append(li);
      }
      cell.append(steps);
    }
    return cell;
  }

  function renderRuntime(item: EnhancementItemWire): HTMLElement {
    const cell = element("dd", "", "rsi-enhancement-runtime");
    const rt = item.runtime;
    const row = element("div", "", "rsi-composer-group");
    if (rt.desired_enabled !== null) {
      row.append(
        element(
          "span",
          t(rt.desired_enabled ? "enhancements.runtime.desiredOn" : "enhancements.runtime.desiredOff"),
          "rsi-surface-badge",
        ),
      );
    }
    row.append(
      element(
        "span",
        t(`enhancements.observed.${rt.observed_state}`),
        rt.observed_state === "active"
          ? "rsi-pill is-ok"
          : rt.observed_state === "failed"
            ? "rsi-pill is-warn"
            : "rsi-pill",
      ),
    );
    if (rt.restart_required) {
      row.append(element("span", t("enhancements.restartRequired"), "rsi-pill is-warn"));
    }
    cell.append(row);
    if (rt.session_pinned_note) {
      cell.append(element("p", t("enhancements.runtime.sessionPinned"), "rsi-muted-note"));
    }
    return cell;
  }

  async function beginPreview(item: EnhancementItemWire) {
    const { target, proposed_enabled } = item.configuration;
    if (!target || proposed_enabled === null) return;
    requestAbort?.abort();
    const call = new AbortController();
    requestAbort = call;
    setStatus("info", () => t("plugin.state.loading"));
    try {
      const preview = await setup.previewProfileLeaf(target, proposed_enabled, call.signal);
      if (lifetime.signal.aborted || call.signal.aborted) return;
      activePreview = { itemId: item.id, preview, committing: false };
      setStatus("info", null);
      renderList();
    } catch (error) {
      if (lifetime.signal.aborted || call.signal.aborted) return;
      activePreview = null;
      const detail = error instanceof Error ? error.message : String(error);
      setStatus("error", () => detail);
      renderList();
    }
  }

  async function confirmCommit(item: EnhancementItemWire) {
    if (!activePreview || activePreview.itemId !== item.id || activePreview.committing) return;
    const { preview } = activePreview;
    if (preview.enabled && requiresOsRuntimeDisclosure(item.id, preview.plugin)) {
      const confirmed = await new Promise<boolean>(resolve => {
        showConfirmation(
          doc,
          {
            action: "confirm-external-runtime",
            title: t("plugins.runtimeTrustTitle"),
            message: t("plugins.runtimeTrustMessage"),
            items: [
              t("plugins.runtimeTrustCreds"),
              t("plugins.runtimeTrustFs"),
              t("plugins.runtimeTrustExec"),
            ],
            confirm: t("plugins.runtimeTrustConfirm"),
            danger: true,
          },
          resolve,
        );
      });
      if (!confirmed || lifetime.signal.aborted) return;
    }

    activePreview = { ...activePreview, committing: true };
    renderList();
    setStatus("info", () => t("pluginSettings.saving"));
    try {
      const outcome = await setup.commitProfileLeaf(preview, lifetime.signal);
      if (lifetime.signal.aborted) return;
      activePreview = null;
      if (outcome.state === "saved") {
        setStatus(
          "info",
          () => `${t("plugins.profileSaved")} ${profileApplication(outcome.application, outcome.directory_synced)}`,
        );
        await loadCatalog(true);
        return;
      }
      if (outcome.state === "unknown") {
        // Never replay an uncertain write automatically; require an explicit fresh read.
        setStatus("unknown", () => t("enhancements.commitUnknown"));
        renderList();
        return;
      }
      setStatus(
        "error",
        () =>
          outcome.state === "failed" && outcome.failure?.kind === "conflict"
            ? t("enhancements.commitConflict")
            : t("plugins.saveRejected"),
      );
      await loadCatalog(true);
    } catch (error) {
      if (lifetime.signal.aborted) return;
      activePreview = null;
      if (error instanceof MuxCallError && error.kind === "outcome_unknown") {
        // Never replay an uncertain write automatically; require an explicit fresh read.
        setStatus("unknown", () => t("enhancements.commitUnknown"));
        renderList();
        return;
      }
      const detail = error instanceof Error ? error.message : String(error);
      setStatus("error", () => detail);
      renderList();
    }
  }

  function renderActions(item: EnhancementItemWire): HTMLElement | null {
    const cfg = item.configuration;
    const footer = element("footer", "", "rsi-enhancement-actions");

    if (
      cfg.status === "ready" &&
      cfg.editable_leaf_mode === "single_leaf" &&
      cfg.target &&
      cfg.proposed_enabled !== null
    ) {
      if (activePreview && activePreview.itemId === item.id) {
        const { preview, committing } = activePreview;
        const review = element("div", "", "rsi-enhancement-review");
        review.dataset.reviewItem = item.id;
        review.append(
          element(
            "p",
            t("enhancements.reviewSummary", {
              profile: preview.target.profile,
              leaf: preview.target.leaf,
              state: t(preview.enabled ? "enhancements.runtime.desiredOn" : "enhancements.runtime.desiredOff"),
            }),
          ),
          element("code", `${preview.digest.slice(0, 16)} · ${preview.host_epoch.slice(0, 12)}`),
        );
        const buttons = element("div", "", "rsi-inline-row");
        const commitBtn = button(
          t("enhancements.confirmSave"),
          () => void confirmCommit(item),
          "rsi-btn rsi-btn-primary",
        );
        commitBtn.dataset.action = `commit-enhancement-${item.id}`;
        commitBtn.disabled = committing;
        const cancelBtn = button(
          t("common.cancel"),
          () => {
            activePreview = null;
            renderList();
          },
          "rsi-btn-ghost",
        );
        cancelBtn.disabled = committing;
        buttons.append(commitBtn, cancelBtn);
        review.append(buttons);
        footer.append(review);
        return footer;
      }

      const previewBtn = button(
        t(cfg.proposed_enabled ? "enhancements.previewEnable" : "enhancements.previewDisable"),
        () => void beginPreview(item),
        "rsi-btn rsi-btn-primary",
      );
      previewBtn.dataset.action = `preview-enhancement-${item.id}`;
      footer.append(previewBtn);
      return footer;
    }

    if (cfg.next_action === "copy_profile") {
      const openProfileBtn = button(t("enhancements.openProfileTab"), nav.openProfile);
      openProfileBtn.dataset.action = `open-profile-${item.id}`;
      const hint = element("code", "rsi profile copy standard my-profile");
      footer.append(openProfileBtn, hint);
      return footer;
    }

    if (cfg.next_action === "manage_package" && catalog?.package_authority === "owner") {
      const openMarketBtn = button(t("enhancements.openMarketTab"), nav.openDiscover);
      openMarketBtn.dataset.action = `open-market-${item.id}`;
      const hint = element("code", `rsi plugin install --local <dir>`);
      footer.append(openMarketBtn, hint);
      return footer;
    }

    if (cfg.next_action === "upgrade_to_full") {
      footer.append(
        element(
          "code",
          "node apps/devtools/build.mjs core <dir> --edition full && rsi core upgrade --local <dir>",
        ),
      );
      return footer;
    }

    return null;
  }

  function renderList() {
    list.replaceChildren();
    renderBadges();
    ownerNotice.hidden = catalog?.package_authority !== "owner_only";
    if (!catalog) return;

    for (const item of catalog.items) {
      const card = element("article", "", "rsi-enhancement-card");
      card.dataset.enhancementId = item.id;
      card.dataset.enhancementStatus = item.configuration.status;

      const cardHead = element("div", "", "rsi-card-header");
      const nameBlock = element("div", "", "rsi-enhancement-title");
      nameBlock.append(element("strong", itemTitle(item.id)));
      const summary = itemSummary(item.id);
      if (summary) nameBlock.append(element("p", summary, "rsi-muted-note"));
      cardHead.append(
        nameBlock,
        element("span", t(`enhancements.category.${item.category}`), "rsi-surface-badge"),
      );
      card.append(cardHead);

      const dims = element("dl", "", "rsi-enhancement-dims");
      dims.append(
        element("dt", t("enhancements.dim.availability")),
        renderAvailability(item),
      );
      if (item.category === "package" || item.package !== null) {
        dims.append(
          element("dt", t("enhancements.dim.package")),
          renderPackage(item),
        );
      }
      dims.append(
        element("dt", t("enhancements.dim.configuration")),
        renderConfiguration(item),
        element("dt", t("enhancements.dim.runtime")),
        renderRuntime(item),
      );
      card.append(dims);

      const footer = renderActions(item);
      if (footer) card.append(footer);
      list.append(card);
    }
  }

  async function loadCatalog(preserveNotice = false) {
    if (loading) return;
    requestAbort?.abort();
    const call = new AbortController();
    requestAbort = call;
    loading = true;
    refresh.disabled = true;
    if (!preserveNotice) {
      setStatus("info", () => t("plugin.state.loading"));
    }
    try {
      const next = await setup.readEnhancementsCatalog(call.signal);
      if (lifetime.signal.aborted || call.signal.aborted) return;
      catalog = next;
      if (!preserveNotice) setStatus("info", null);
      renderList();
    } catch (error) {
      if (lifetime.signal.aborted || call.signal.aborted) return;
      const rejection = error instanceof MuxCallError ? error : undefined;
      if (rejection?.kind === "unauthorized") {
        catalog = null;
        renderList();
        setStatus("error", () => t("enhancements.unauthorized"));
      } else {
        setStatus("error", () => t("enhancements.readFailed"));
      }
    } finally {
      if (!lifetime.signal.aborted && !call.signal.aborted) {
        loading = false;
        refresh.disabled = false;
      }
    }
  }

  function labels() {
    title.textContent = t("enhancements.title");
    intro.textContent = t("enhancements.intro");
    refresh.textContent = t("tasks.refresh");
    ownerNotice.textContent = t("enhancements.ownerFenceNotice");
    renderStatus();
    renderList();
  }

  labels();
  const stopLocale = localeStore.subscribe(labels);
  void loadCatalog();

  return {
    refresh: () => void loadCatalog(),
    dispose() {
      lifetime.abort();
      requestAbort?.abort();
      stopLocale();
      panel.replaceChildren();
    },
  };
}
