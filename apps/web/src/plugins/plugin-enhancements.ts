import { showConfirmation } from "../features/composer/confirmation.ts";
import { pluginControls } from "./plugin-controls.ts";
import { localeStore, profileApplication, t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import {
  commitProfileLeaf,
  previewProfileLeaf,
  readEnhancementsCatalog,
  type EnhancementCatalogWire,
  type EnhancementItemWire,
  type LeafPreview,
  type ProfileTarget,
} from "../models/plugin-catalog.ts";

export interface EnhancementNavCallbacks {
  openProfile(): void;
  openDiscover(): void;
}

export const capabilityCards = [
  "browser",
  "deploy-check",
  "extension-agent",
  "lsp",
  "program",
  "ssh",
] as const;

export const KNOWN_ITEMS = new Set([
  "node-runtime",
  ...capabilityCards,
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
  "package_store.busy",
  "package_store.unreadable",
]);

const COPY_PROFILE_CMD = "rsi profile host copy standard my-profile";
const FULL_UPGRADE_CMD =
  "node apps/devtools/build.mjs core <dir> --edition full && rsi core upgrade --local <dir>";

interface ActiveReview {
  opId: number;
  itemId: string;
  target: ProfileTarget;
  proposedEnabled: boolean;
  hostEpoch: string;
  preview: LeafPreview;
  phase: "reviewing" | "confirming" | "committing";
}

interface PendingReconciliation {
  itemId: string;
  reason: "unknown" | "conflict";
}

function sameTarget(a: ProfileTarget | null | undefined, b: ProfileTarget): boolean {
  return Boolean(a && a.root === b.root && a.profile === b.profile && a.leaf === b.leaf);
}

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
  if (step.startsWith("stale_package_lease:")) {
    return t("enhancements.step.stale_package_lease", {
      name: step.slice("stale_package_lease:".length),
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
  mux: MuxClient,
  nav: EnhancementNavCallbacks,
) {
  const doc = panel.ownerDocument;
  const { element, button } = pluginControls(doc);
  const lifetime = new AbortController();

  // Separate request lifecycles so preview never strands refresh loading state (#18).
  let catalogAbort: AbortController | undefined;
  let catalogReqId = 0;
  let previewAbort: AbortController | undefined;
  let previewReqId = 0;
  let opSeq = 0;

  let catalog: EnhancementCatalogWire | null = null;
  let statusMessage: (() => string) | null = null;
  let statusKind: "info" | "error" | "unknown" = "info";
  let localStatuses = new Map<string, { kind: "info" | "error" | "unknown"; message: () => string }>();
  let activeReview: ActiveReview | null = null;
  let reconciliation: PendingReconciliation | null = null;
  const cardNodes = new Map<string, HTMLElement>();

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

  const unavailableNotice = element("p", "", "rsi-enhancements-notice");
  unavailableNotice.dataset.state = "error";
  unavailableNotice.dataset.fence = "package-store-unavailable";
  unavailableNotice.setAttribute("role", "status");
  unavailableNotice.hidden = true;

  const coreBanner = element("details", "", "rsi-enhancements-banner");
  coreBanner.dataset.banner = "core-upgrade";
  const coreBannerSummary = element("summary");
  const coreBannerBody = element("p");
  const coreBannerCode = element("code", FULL_UPGRADE_CMD);
  coreBanner.append(coreBannerSummary, coreBannerBody, coreBannerCode);
  coreBanner.hidden = true;

  const list = element("div", "", "rsi-enhancements-list");
  root.append(header, intro, notice, ownerNotice, unavailableNotice, coreBanner, list);
  panel.replaceChildren(root);

  function isMutationBusy(): boolean {
    return activeReview?.phase === "confirming" || activeReview?.phase === "committing";
  }

  function setStatus(kind: "info" | "error" | "unknown", message: (() => string) | null) {
    statusKind = kind;
    statusMessage = message;
    renderStatus();
  }

  function setCardStatus(
    itemId: string,
    kind: "info" | "error" | "unknown",
    message: (() => string) | null,
  ) {
    if (!message) localStatuses.delete(itemId);
    else localStatuses.set(itemId, { kind, message });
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

  function renderBanners() {
    badges.replaceChildren();
    if (!catalog) {
      ownerNotice.hidden = true;
      unavailableNotice.hidden = true;
      coreBanner.hidden = true;
      return;
    }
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

    ownerNotice.hidden = catalog.package_authority !== "owner_only";
    if (catalog.package_authority === "unavailable") {
      const reason = catalog.package_unavailable_reason
        ? reasonText(catalog.package_unavailable_reason)
        : t("enhancements.pkg.unavailable");
      unavailableNotice.textContent = t("enhancements.packageUnavailableNotice", { reason });
      unavailableNotice.hidden = false;
    } else {
      unavailableNotice.hidden = true;
      unavailableNotice.textContent = "";
    }

    const hasNotCompiled =
      catalog.edition === "core" &&
      catalog.items.some(item => item.availability.platform_supported && !item.availability.compiled);
    coreBanner.hidden = !hasNotCompiled;
    coreBannerSummary.textContent = t("enhancements.coreEditionBannerTitle");
    coreBannerBody.textContent = t("enhancements.coreEditionBannerBody");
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
    if (catalog?.package_authority === "unavailable") {
      cell.append(element("span", t("enhancements.pkg.unavailable"), "rsi-pill is-warn"));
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
      selectedRow.append(element("span", t("enhancements.pkg.selected")), digestBadge);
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

    const leasedRow = element("div", "", "rsi-composer-group");
    if (pkg.leased_digests.length) {
      leasedRow.append(element("span", t("enhancements.pkg.leased")));
      for (const digest of pkg.leased_digests) {
        const leasedBadge = element("span", shortDigest(digest), "rsi-surface-badge");
        leasedBadge.title = digest;
        leasedBadge.dataset.leasedDigest = digest;
        leasedRow.append(leasedBadge);
      }
      if (pkg.leased_digests_truncated) {
        leasedRow.append(element("span", t("enhancements.pkg.leasedTruncated"), "rsi-muted-note"));
      }
    } else {
      leasedRow.append(element("span", t("enhancements.pkg.noLeases"), "rsi-muted-note"));
    }
    if (pkg.stale_lease_present) {
      const stale = element("span", t("enhancements.pkg.staleLease"), "rsi-pill is-warn");
      stale.dataset.staleLease = "true";
      leasedRow.append(stale);
    }
    cell.append(leasedRow);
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

    const filteredSteps = cfg.guidance_steps.filter(step => step !== "rebuild_full_edition");
    if (filteredSteps.length) {
      const listEl = element("ol", "", "rsi-enhancement-steps");
      for (const step of filteredSteps) {
        const li = element("li", stepText(step));
        li.dataset.guidanceStep = step;
        listEl.append(li);
      }
      if (cfg.status === "ready") {
        // Preserve post-toggle prerequisites (e.g. preset/helper/shared Node) even on Ready rows (#22).
        const details = element("details", "", "rsi-enhancement-steps-details");
        details.append(element("summary", t("enhancements.additionalSteps")), listEl);
        cell.append(details);
      } else {
        cell.append(listEl);
      }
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
          : rt.observed_state === "failed" || rt.observed_state === "partial"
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

  function focusSelectorInCard(itemId: string, selector: string) {
    const card = cardNodes.get(itemId);
    const el = card?.querySelector?.<HTMLElement>(selector);
    el?.focus?.();
  }

  async function beginPreview(item: EnhancementItemWire) {
    if (reconciliation || isMutationBusy()) return;
    const { target, proposed_enabled } = item.configuration;
    if (!target || proposed_enabled === null || !catalog) return;

    const expectedEpoch = catalog.host_epoch;
    previewAbort?.abort();
    const call = new AbortController();
    previewAbort = call;
    const reqId = ++previewReqId;

    setCardStatus(item.id, "info", () => t("plugin.state.loading"));
    updateCardInPlace(item.id);
    try {
      const preview = await previewProfileLeaf(
        mux,
        target,
        proposed_enabled,
        call.signal,
        expectedEpoch,
      );
      if (lifetime.signal.aborted || call.signal.aborted || reqId !== previewReqId) return;
      if (reconciliation || isMutationBusy()) return;
      const previousItemId = activeReview?.itemId;
      activeReview = {
        opId: ++opSeq,
        itemId: item.id,
        target,
        proposedEnabled: proposed_enabled,
        hostEpoch: expectedEpoch,
        preview,
        phase: "reviewing",
      };
      setCardStatus(item.id, "info", null);
      if (previousItemId && previousItemId !== item.id) {
        updateCardInPlace(previousItemId);
      }
      updateCardInPlace(item.id);
      focusSelectorInCard(item.id, `[data-action="commit-enhancement-${item.id}"]`);
    } catch (error) {
      if (lifetime.signal.aborted || call.signal.aborted || reqId !== previewReqId) return;
      if (activeReview?.itemId === item.id) {
        activeReview = null;
      }
      const detail = error instanceof Error ? error.message : String(error);
      setCardStatus(item.id, "error", () => detail);
      setStatus("error", () => detail);
      updateCardInPlace(item.id);
    }
  }

  async function confirmCommit(item: EnhancementItemWire) {
    const op = activeReview;
    if (!op || op.itemId !== item.id || op.phase !== "reviewing" || reconciliation) return;
    const { preview } = op;

    if (preview.enabled && requiresOsRuntimeDisclosure(item.id, preview.plugin)) {
      op.phase = "confirming";
      refreshAllActionStates();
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
      if (lifetime.signal.aborted || activeReview !== op) return;
      if (!confirmed) {
        op.phase = "reviewing";
        refreshAllActionStates();
        focusSelectorInCard(item.id, `[data-action="commit-enhancement-${item.id}"]`);
        return;
      }
    }

    op.phase = "committing";
    setCardStatus(item.id, "info", () => t("pluginSettings.saving"));
    refreshAllActionStates();
    setStatus("info", () => t("pluginSettings.saving"));

    try {
      const outcome = await commitProfileLeaf(mux, preview, lifetime.signal);
      if (lifetime.signal.aborted) return;
      // Only settle state owned by this exact operation (#19).
      if (activeReview === op) activeReview = null;

      if (outcome.state === "saved") {
        reconciliation = null;
        const msg = () =>
          `${t("plugins.profileSaved")} ${profileApplication(outcome.application, outcome.directory_synced)}`;
        setCardStatus(item.id, "info", msg);
        setStatus("info", msg);
        await loadCatalog(true);
        focusSelectorInCard(item.id, `[data-action="preview-enhancement-${item.id}"]`);
        return;
      }

      if (outcome.state === "unknown") {
        // Lock retries behind an explicit successful Refresh (#20).
        reconciliation = { itemId: op.itemId, reason: "unknown" };
        setCardStatus(item.id, "unknown", () => t("enhancements.commitUnknown"));
        setStatus("unknown", () => t("enhancements.commitUnknown"));
        refreshAllActionStates();
        focusSelectorInCard(item.id, `[data-action="reconcile-enhancement-${item.id}"]`);
        return;
      }

      if (outcome.state === "failed" && outcome.failure?.kind === "conflict") {
        reconciliation = { itemId: op.itemId, reason: "conflict" };
        setCardStatus(item.id, "error", () => t("enhancements.commitConflict"));
        setStatus("error", () => t("enhancements.commitConflict"));
        refreshAllActionStates();
        await loadCatalog(true);
        return;
      }

      setCardStatus(item.id, "error", () => t("plugins.saveRejected"));
      setStatus("error", () => t("plugins.saveRejected"));
      await loadCatalog(true);
    } catch (error) {
      if (lifetime.signal.aborted) return;
      if (activeReview === op) activeReview = null;

      if (error instanceof MuxCallError && error.kind === "outcome_unknown") {
        reconciliation = { itemId: op.itemId, reason: "unknown" };
        setCardStatus(item.id, "unknown", () => t("enhancements.commitUnknown"));
        setStatus("unknown", () => t("enhancements.commitUnknown"));
        refreshAllActionStates();
        focusSelectorInCard(item.id, `[data-action="reconcile-enhancement-${item.id}"]`);
        return;
      }
      const detail = error instanceof Error ? error.message : String(error);
      setCardStatus(item.id, "error", () => detail);
      setStatus("error", () => detail);
      refreshAllActionStates();
    }
  }

  function renderActions(item: EnhancementItemWire): HTMLElement | null {
    const cfg = item.configuration;
    const footer = element("footer", "", "rsi-enhancement-actions");
    const local = localStatuses.get(item.id);
    if (local) {
      const localNote = element("p", local.message(), "rsi-enhancement-local-status");
      localNote.setAttribute("role", "status");
      localNote.dataset.state = local.kind;
      footer.append(localNote);
    }

    if (
      cfg.status === "ready" &&
      cfg.editable_leaf_mode === "single_leaf" &&
      cfg.target &&
      cfg.proposed_enabled !== null
    ) {
      if (reconciliation && reconciliation.itemId === item.id) {
        const reconcileBtn = button(
          t("enhancements.reconcileAction"),
          () => void loadCatalog(),
          "rsi-btn rsi-btn-primary",
        );
        reconcileBtn.dataset.action = `reconcile-enhancement-${item.id}`;
        footer.append(reconcileBtn);
        return footer;
      }

      if (activeReview && activeReview.itemId === item.id) {
        const { preview, phase } = activeReview;
        const busy = phase !== "reviewing";
        const review = element("div", "", "rsi-enhancement-review");
        review.dataset.reviewItem = item.id;
        review.append(
          element(
            "p",
            t("enhancements.reviewSummary", {
              profile: preview.target.profile,
              leaf: preview.target.leaf,
              state: t(
                preview.enabled
                  ? "enhancements.runtime.desiredOn"
                  : "enhancements.runtime.desiredOff",
              ),
            }),
          ),
        );
        const details = element("details");
        details.append(
          element("summary", t("enhancements.reviewDetails")),
          element(
            "code",
            t("enhancements.reviewDetailsNote", {
              digest: preview.digest.slice(0, 16),
              epoch: preview.host_epoch.slice(0, 12),
            }),
          ),
        );
        review.append(details);

        const buttons = element("div", "", "rsi-inline-row");
        const commitBtn = button(
          t("enhancements.confirmSave"),
          () => void confirmCommit(item),
          "rsi-btn rsi-btn-primary",
        );
        commitBtn.dataset.action = `commit-enhancement-${item.id}`;
        commitBtn.disabled = busy || reconciliation !== null;
        const cancelBtn = button(
          t("common.cancel"),
          () => {
            if (activeReview?.itemId === item.id && activeReview.phase === "reviewing") {
              activeReview = null;
              setCardStatus(item.id, "info", null);
              updateCardInPlace(item.id);
              focusSelectorInCard(item.id, `[data-action="preview-enhancement-${item.id}"]`);
            }
          },
          "rsi-btn-ghost",
        );
        cancelBtn.dataset.action = `cancel-enhancement-${item.id}`;
        cancelBtn.disabled = busy;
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
      previewBtn.disabled = isMutationBusy() || reconciliation !== null;
      footer.append(previewBtn);
      return footer;
    }

    if (cfg.next_action === "copy_profile") {
      const openProfileBtn = button(t("enhancements.openProfileTab"), nav.openProfile);
      openProfileBtn.dataset.action = `open-profile-${item.id}`;
      const hint = element("p", t("enhancements.copyProfileHint"), "rsi-muted-note");
      const cmd = element("code", COPY_PROFILE_CMD);
      footer.append(openProfileBtn, hint, cmd);
      return footer;
    }

    if (cfg.next_action === "request_grant") {
      footer.append(element("p", t("enhancements.requestGrantHint"), "rsi-muted-note"));
      return footer;
    }

    if (cfg.next_action === "configure_node_runtime") {
      const openProfileBtn = button(t("enhancements.openProfileTab"), nav.openProfile);
      openProfileBtn.dataset.action = `open-profile-${item.id}`;
      footer.append(
        openProfileBtn,
        element("p", t("enhancements.configureNodeHint"), "rsi-muted-note"),
      );
      return footer;
    }

    if (cfg.next_action === "manage_package" && catalog?.package_authority === "owner") {
      const openMarketBtn = button(t("enhancements.openMarketTab"), nav.openDiscover);
      openMarketBtn.dataset.action = `open-market-${item.id}`;
      footer.append(openMarketBtn);
      if (!item.package?.selected_digest) {
        footer.append(element("code", "rsi plugin install --local <dir>"));
      }
      return footer;
    }

    if (cfg.next_action === "upgrade_to_full") {
      footer.append(element("p", t("enhancements.upgradeBannerHint"), "rsi-muted-note"));
      return footer;
    }

    return local ? footer : null;
  }

  function populateCard(card: HTMLElement, item: EnhancementItemWire) {
    card.dataset.enhancementId = item.id;
    card.dataset.enhancementStatus = item.configuration.status;

    const cardHead = element("div", "", "rsi-card-header");
    const nameBlock = element("div", "", "rsi-enhancement-title");
    nameBlock.append(element("h3", itemTitle(item.id)));
    const summary = itemSummary(item.id);
    if (summary) nameBlock.append(element("p", summary, "rsi-muted-note"));
    cardHead.append(
      nameBlock,
      element("span", t(`enhancements.category.${item.category}`), "rsi-surface-badge"),
    );

    const dims = element("dl", "", "rsi-enhancement-dims");
    dims.append(element("dt", t("enhancements.dim.availability")), renderAvailability(item));
    if (item.category === "package" || item.package !== null) {
      dims.append(element("dt", t("enhancements.dim.package")), renderPackage(item));
    }
    dims.append(
      element("dt", t("enhancements.dim.configuration")),
      renderConfiguration(item),
      element("dt", t("enhancements.dim.runtime")),
      renderRuntime(item),
    );

    const children: HTMLElement[] = [cardHead, dims];
    const footer = renderActions(item);
    if (footer) children.push(footer);
    card.replaceChildren(...children);
  }

  function updateCardInPlace(itemId: string) {
    if (!catalog) return;
    const item = catalog.items.find(candidate => candidate.id === itemId);
    const card = cardNodes.get(itemId);
    if (!item || !card) return;
    const existingFooter = card.querySelector?.<HTMLElement>("footer.rsi-enhancement-actions");
    const nextFooter = renderActions(item);
    if (existingFooter && nextFooter) {
      existingFooter.replaceWith?.(nextFooter);
      if (!existingFooter.replaceWith) {
        // Fallback for minimal fake DOM in unit tests.
        populateCard(card, item);
      }
    } else {
      populateCard(card, item);
    }
  }

  function refreshAllActionStates() {
    if (!catalog) return;
    for (const item of catalog.items) {
      updateCardInPlace(item.id);
    }
  }

  let revealId: string | undefined;
  function reveal(id?: string) {
    revealId = id;
    if (!catalog || !id) return;
    revealId = undefined;
    const heading = cardNodes.get(id)?.querySelector("h3");
    if (!heading || panel.hidden) return;
    heading.tabIndex = -1;
    heading.focus({preventScroll:true});
    heading.scrollIntoView({block:"start"});
  }

  function renderList() {
    renderBanners();
    if (!catalog) {
      cardNodes.clear();
      list.replaceChildren();
      return;
    }

    // The Plugins rail owns live Settings switches and their state.
    const enhancements = catalog.items.filter(item => item.configuration.editable_leaf_mode !== "live_setting");
    const nextIds = new Set(enhancements.map(item => item.id));
    for (const [id, node] of [...cardNodes.entries()]) {
      if (!nextIds.has(id)) {
        node.remove();
        cardNodes.delete(id);
      }
    }

    const ordered: HTMLElement[] = [];
    for (const item of enhancements) {
      let card = cardNodes.get(item.id);
      if (!card) {
        card = element("article", "", "rsi-enhancement-card");
        cardNodes.set(item.id, card);
      }
      populateCard(card, item);
      ordered.push(card);
    }
    list.replaceChildren(...ordered);
    if (revealId) reveal(revealId);
  }

  function reconcileActiveReview(next: EnhancementCatalogWire) {
    if (!activeReview || activeReview.phase !== "reviewing") return;
    const match = next.items.find(item => item.id === activeReview!.itemId);
    const stillValid =
      next.host_epoch === activeReview.hostEpoch &&
      match &&
      match.configuration.status === "ready" &&
      match.configuration.editable_leaf_mode === "single_leaf" &&
      sameTarget(match.configuration.target, activeReview.target) &&
      match.configuration.proposed_enabled === activeReview.proposedEnabled;
    if (!stillValid) {
      activeReview = null;
    }
  }

  async function loadCatalog(preserveNotice = false) {
    catalogAbort?.abort();
    const call = new AbortController();
    catalogAbort = call;
    const reqId = ++catalogReqId;

    refresh.disabled = true;
    if (!preserveNotice) {
      setStatus("info", () => t("plugin.state.loading"));
    }
    try {
      const next = await readEnhancementsCatalog(mux, call.signal);
      if (lifetime.signal.aborted || call.signal.aborted || reqId !== catalogReqId) return;
      reconcileActiveReview(next);
      catalog = next;
      // A fresh, successful catalog read resolves pending reconciliation uncertainty (#20).
      reconciliation = null;
      if (!preserveNotice) {
        localStatuses.clear();
        setStatus("info", null);
      }
      renderList();
    } catch (error) {
      if (lifetime.signal.aborted || call.signal.aborted || reqId !== catalogReqId) return;
      // Preserve `reconciliation` across a failed refresh (#20).
      const rejection = error instanceof MuxCallError ? error : undefined;
      if (rejection?.kind === "unauthorized") {
        activeReview = null;
        catalog = null;
        renderList();
        setStatus("error", () => t("enhancements.unauthorized"));
      } else {
        setStatus("error", () => t("enhancements.readFailed"));
      }
    } finally {
      if (!lifetime.signal.aborted && reqId === catalogReqId) {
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
    reveal,
    refresh: () => {
      if (!isMutationBusy()) void loadCatalog(reconciliation !== null);
    },
    dispose() {
      lifetime.abort();
      catalogAbort?.abort();
      previewAbort?.abort();
      stopLocale();
      panel.replaceChildren();
    },
  };
}
