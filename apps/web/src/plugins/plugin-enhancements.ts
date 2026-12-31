import { confirmExternalRuntime, pluginControls, requiresExternalRuntime } from "./plugin-controls.ts";
import { localeStore, profileApplication, t } from "../kernel/i18n.ts";
import { MuxCallError, type MuxClient } from "../kernel/mux-client.ts";
import {
  commitProfileLeaf,
  previewProfileLeaf,
  readEnhancementsCatalog,
  type EnhancementCatalogWire,
  type EnhancementItemWire,
  type LeafPreview,
  sameProfileTarget,
} from "../models/plugin-catalog.ts";

export interface EnhancementNavCallbacks {
  syncHeaderRefresh(): void;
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

const COPY_PROFILE_CMD = "rsi profile host copy standard my-profile";
const FULL_UPGRADE_CMD =
  "node apps/devtools/build.mjs core <dir> --edition full && rsi core upgrade --local <dir>";

type ActiveReview = {
  itemId: string;
  call: AbortController;
} & (
  | { phase: "loading"; preview: Pick<LeafPreview, "target" | "host_epoch" | "enabled"> }
  | { phase: "reviewing" | "confirming" | "committing"; preview: LeafPreview }
);

function enhancementText(key: string, fallback: string): string {
  const translated = t(key);
  return translated === key ? fallback : translated;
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
  return enhancementText(`enhancements.step.${step}`, step);
}

function shortDigest(digest: string): string {
  return `sha256:${digest.slice(0, 12)}`;
}

export function mountPluginEnhancements(
  panel: HTMLElement,
  mux: MuxClient,
  nav: EnhancementNavCallbacks,
) {
  const doc = panel.ownerDocument;
  const { element, button } = pluginControls(doc);

  let catalogAbort: AbortController | undefined;
  let catalog: EnhancementCatalogWire | null = null;
  let catalogError: string | undefined;
  const localStatuses = new Map<string, () => string>();
  let activeReview: ActiveReview | null = null;
  let reconcileId: string | null = null;
  let cardNodes = new Map<string, HTMLElement>();

  const root = element("div", "", "rsi-enhancements");
  root.dataset.section = "official-enhancements";

  const header = element("div", "", "rsi-enhancements-heading");
  const title = element("h2");
  const badges = element("div", "", "rsi-composer-group");
  header.append(title, badges);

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

  function guide(id: string, command: string) {
    const details = element("details", "", "rsi-enhancements-banner");
    details.dataset.banner = id;
    const summary = element("summary");
    const body = element("p");
    details.append(summary, body, element("code", command));
    return { details, summary, body };
  }
  const core = guide("core-upgrade", FULL_UPGRADE_CMD);
  const copy = guide("copy-profile", COPY_PROFILE_CMD);

  const list = element("div", "", "rsi-enhancements-list");
  root.append(header, notice, ownerNotice, unavailableNotice, core.details, copy.details, list);
  panel.replaceChildren(root);

  function isMutationBusy(): boolean {
    return activeReview?.phase === "confirming" || activeReview?.phase === "committing";
  }

  function renderStatus() {
    notice.hidden = !!catalog && !catalogError;
    notice.dataset.state = catalogError ? "error" : "info";
    notice.textContent = notice.hidden ? "" : t(catalogError ?? "plugin.state.loading");
  }

  function renderBanners() {
    badges.replaceChildren();
    if (!catalog) {
      ownerNotice.hidden = true;
      unavailableNotice.hidden = true;
      core.details.hidden = copy.details.hidden = true;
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
        ? enhancementText(`enhancements.reason.${catalog.package_unavailable_reason}`, catalog.package_unavailable_reason)
        : t("enhancements.pkg.unavailable");
      unavailableNotice.textContent = t("enhancements.packageUnavailableNotice", { reason });
      unavailableNotice.hidden = false;
    } else {
      unavailableNotice.hidden = true;
      unavailableNotice.textContent = "";
    }

    core.details.hidden = !catalog.items.some(item => item.configuration.next_action === "upgrade_to_full");
    copy.details.hidden = !catalog.items.some(item => item.configuration.next_action === "copy_profile");
  }

  function renderAvailability(item: EnhancementItemWire): HTMLElement {
    const cell = element("dd", "", "rsi-composer-group");
    const { availability } = item;
    if (!availability.platform_supported) {
      cell.append(element("span", t("enhancements.avail.platformUnsupported"), "rsi-pill"));
    } else if (!availability.compiled) {
      cell.append(element("span", t("enhancements.avail.notCompiled"), "rsi-pill"));
    } else if (availability.missing_runtime_config) {
      cell.append(element("span", t("enhancements.avail.nodeMissing"), "rsi-pill"));
    } else {
      cell.append(element("span", t("enhancements.avail.compiled"), "rsi-pill is-ok"));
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
      cell.append(element("span", t("enhancements.pkg.unavailable"), "rsi-muted-note"));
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
    );
    if (cfg.editable_leaf_mode === "multi_step" || cfg.editable_leaf_mode === "agent_preset" ||
        cfg.editable_leaf_mode === "package_only") {
      head.append(element("span", t(`enhancements.mode.${cfg.editable_leaf_mode}`), "rsi-surface-badge"));
    }
    cell.append(head);

    if (cfg.blocking_reasons.length) {
      const reasons = element("ul", "", "rsi-enhancement-reasons");
      for (const code of cfg.blocking_reasons) {
        if (code === "runtime.missing_node_config" && item.availability.missing_runtime_config) continue;
        const reason = code === "auth.missing_grant"
          ? t(cfg.proposed_enabled ? "enhancements.grantEnable" : "enhancements.grantDisable")
          : enhancementText(`enhancements.reason.${code}`, code);
        const li = element("li", reason);
        li.dataset.blockingReason = code;
        reasons.append(li);
      }
      if (reasons.children.length) cell.append(reasons);
    }

    if (cfg.guidance_steps.length) {
      const listEl = element("ol", "", "rsi-enhancement-steps");
      for (const step of cfg.guidance_steps) {
        if (step === "rebuild_full_edition") continue;
        const li = element("li", stepText(step));
        li.dataset.guidanceStep = step;
        listEl.append(li);
      }
      if (!listEl.children.length) return cell;
      if (cfg.status === "ready") {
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
    if (rt.desired_enabled !== null && rt.observed_state !== (rt.desired_enabled ? "active" : "disabled")) {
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

  function focusAction(id: string, action: "preview" | "commit" | "reconcile") {
    const focused = doc.activeElement;
    if (focused?.isConnected && focused !== doc.body) return;
    const card = cardNodes.get(id);
    const button = card?.querySelector<HTMLElement>(`[data-action="${action}-enhancement-${id}"]`);
    (button ?? card?.querySelector<HTMLElement>(".rsi-enhancement-local-status"))?.focus();
  }

  function clearReview() {
    activeReview?.call.abort();
    activeReview = null;
  }

  async function beginPreview(item: EnhancementItemWire) {
    if (reconcileId || isMutationBusy()) return;
    const { target, proposed_enabled: enabled } = item.configuration;
    if (!target || enabled === null || !catalog) return;

    const previous = activeReview?.itemId;
    clearReview();
    const call = new AbortController();
    const epoch = catalog.host_epoch;
    activeReview = {
      itemId: item.id, phase: "loading", call,
      preview: { target, enabled, host_epoch: epoch },
    };
    localStatuses.delete(item.id);
    if (previous && previous !== item.id) updateCardInPlace(previous);
    updateCardInPlace(item.id);
    try {
      const preview = await previewProfileLeaf(mux, target, enabled, call.signal, epoch);
      if (call.signal.aborted) return;
      activeReview = { itemId: item.id, call, preview, phase: "reviewing" };
      updateCardInPlace(item.id);
      focusAction(item.id, "commit");
    } catch (error) {
      if (call.signal.aborted) return;
      activeReview = null;
      const detail = error instanceof Error ? error.message : String(error);
      localStatuses.set(item.id, () => detail);
      updateCardInPlace(item.id);
      focusAction(item.id, "preview");
    }
  }

  function unknownCommit(id: string) {
    reconcileId = id;
    localStatuses.set(id, () => t("enhancements.commitUnknown"));
    refreshActions(id);
    focusAction(id, "reconcile");
  }

  async function confirmCommit(item: EnhancementItemWire) {
    const op = activeReview;
    if (!op || op.itemId !== item.id || op.phase !== "reviewing" || reconcileId) return;
    const { preview } = op;

    if (preview.enabled && requiresExternalRuntime(preview.target.leaf, preview.plugin)) {
      op.phase = "confirming";
      refreshActions(item.id);
      const confirmed = await confirmExternalRuntime(doc, op.call.signal);
      if (activeReview !== op) return;
      if (!confirmed) {
        op.phase = "reviewing";
        refreshActions(item.id);
        focusAction(item.id, "commit");
        return;
      }
    }

    // Reads begun before a write cannot resolve a lost commit reply.
    catalogAbort?.abort();
    catalogAbort = undefined;
    op.phase = "committing";
    localStatuses.set(item.id, () => t("pluginSettings.saving"));
    refreshActions(item.id);

    try {
      const outcome = await commitProfileLeaf(mux, preview, op.call.signal);
      if (op.call.signal.aborted) return;
      activeReview = null;

      if (outcome.state === "saved") {
        localStatuses.set(item.id, () =>
          `${t("plugins.profileSaved")} ${profileApplication(outcome.application, outcome.directory_synced)}`);
        await loadCatalog(item.id);
        focusAction(item.id, "preview");
        return;
      }

      if (outcome.state === "unknown" || outcome.state === "pending") {
        unknownCommit(item.id);
        return;
      }

      if (outcome.state === "failed" && outcome.failure?.kind === "conflict") {
        reconcileId = item.id;
        localStatuses.set(item.id, () => t("enhancements.commitConflict"));
        refreshActions(item.id);
      } else {
        localStatuses.set(item.id, () => t("plugins.saveRejected"));
      }
      await loadCatalog(item.id);
      focusAction(item.id, "preview");
    } catch (error) {
      if (op.call.signal.aborted) return;
      activeReview = null;

      if (error instanceof MuxCallError && error.kind === "outcome_unknown") {
        unknownCommit(item.id);
        return;
      }
      const detail = error instanceof Error ? error.message : String(error);
      localStatuses.set(item.id, () => detail);
      refreshActions(item.id);
      focusAction(item.id, "preview");
    }
  }

  function renderActions(item: EnhancementItemWire): HTMLElement | null {
    const cfg = item.configuration;
    const footer = element("footer", "", "rsi-enhancement-actions");
    const local = localStatuses.get(item.id);
    if (local) {
      const localNote = element("p", local(), "rsi-enhancement-local-status");
      localNote.setAttribute("role", "status");
      localNote.tabIndex = -1;
      footer.append(localNote);
    }

    if (
      cfg.status === "ready" &&
      cfg.editable_leaf_mode === "single_leaf" &&
      cfg.target &&
      cfg.proposed_enabled !== null
    ) {
      if (reconcileId === item.id) {
        const reconcileBtn = button(
          t("enhancements.reconcileAction"),
          () => void loadCatalog(),
          "rsi-btn rsi-btn-primary",
        );
        reconcileBtn.dataset.action = `reconcile-enhancement-${item.id}`;
        footer.append(reconcileBtn);
        return footer;
      }

      if (activeReview?.itemId === item.id && activeReview.phase !== "loading") {
        const { preview, phase } = activeReview;
        const busy = phase !== "reviewing";
        const review = element("div", "", "rsi-enhancement-review");
        review.dataset.reviewItem = item.id;
        review.append(
          element("p", t(preview.enabled ? "enhancements.reviewEnable" : "enhancements.reviewDisable", {
            profile: preview.target.profile,
            leaf: preview.target.leaf,
          })),
          element("small", preview.plugin, "rsi-muted-note"),
        );

        const buttons = element("div", "", "rsi-inline-row");
        const commitBtn = button(
          t("enhancements.confirmSave"),
          () => void confirmCommit(item),
          "rsi-btn rsi-btn-primary",
        );
        commitBtn.dataset.action = `commit-enhancement-${item.id}`;
        commitBtn.disabled = busy || reconcileId !== null;
        const cancelBtn = button(
          t("common.cancel"),
          () => {
            if (activeReview?.itemId === item.id && activeReview.phase === "reviewing") {
              activeReview = null;
              localStatuses.delete(item.id);
              updateCardInPlace(item.id);
              focusAction(item.id, "preview");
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

      const loading = activeReview?.itemId === item.id && activeReview.phase === "loading";
      const previewBtn = button(
        loading ? t("plugin.state.loading") : t(cfg.proposed_enabled ? "enhancements.previewEnable" : "enhancements.previewDisable"),
        () => void beginPreview(item),
        "rsi-btn rsi-btn-primary",
      );
      previewBtn.dataset.action = `preview-enhancement-${item.id}`;
      if (loading) previewBtn.setAttribute("aria-busy", "true");
      previewBtn.disabled = loading || isMutationBusy() || reconcileId !== null;
      footer.append(previewBtn);
      return footer;
    }

    if (cfg.next_action === "copy_profile" || cfg.next_action === "configure_node_runtime") {
      const openProfileBtn = button(t("enhancements.openProfileTab"), nav.openProfile);
      openProfileBtn.dataset.action = `open-profile-${item.id}`;
      footer.append(openProfileBtn);
      return footer;
    }

    if (cfg.next_action === "manage_package" && catalog?.package_authority === "owner") {
      const openMarketBtn = button(t("enhancements.openMarketTab"), nav.openDiscover);
      openMarketBtn.dataset.action = `open-market-${item.id}`;
      footer.append(openMarketBtn);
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
    nameBlock.append(element("h3", enhancementText(`enhancements.item.${item.id}.title`, item.id)));
    const summary = enhancementText(`enhancements.item.${item.id}.summary`, "");
    if (summary) nameBlock.append(element("p", summary, "rsi-muted-note"));
    cardHead.append(
      nameBlock,
      element("span", t(`enhancements.category.${item.category}`), "rsi-surface-badge"),
    );

    const dims = element("dl", "", "rsi-enhancement-dims");
    dims.append(element("dt", t("enhancements.dim.availability")), renderAvailability(item));
    if (item.category === "package" && item.availability.compiled && item.availability.platform_supported) {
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
    const existingFooter = card.querySelector("footer.rsi-enhancement-actions");
    const nextFooter = renderActions(item);
    if (existingFooter && nextFooter) existingFooter.replaceWith(nextFooter);
    else if (nextFooter) card.append(nextFooter);
    else existingFooter?.remove();
  }

  function refreshActions(changed: string) {
    const busy = isMutationBusy();
    nav.syncHeaderRefresh();
    updateCardInPlace(changed);
    for (const [id, card] of cardNodes) {
      if (id === changed) continue;
      const preview = card.querySelector<HTMLButtonElement>(`[data-action="preview-enhancement-${id}"]`);
      if (preview) preview.disabled = busy || reconcileId !== null;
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

    const focused = doc.activeElement as HTMLElement | null;
    const previous = cardNodes;
    cardNodes = new Map();
    for (const item of catalog.items) {
      // The Plugins rail owns live Settings switches and their state.
      if (item.configuration.editable_leaf_mode === "live_setting") continue;
      const card = previous.get(item.id) ?? element("article", "", "rsi-enhancement-card");
      populateCard(card, item);
      cardNodes.set(item.id, card);
    }
    list.replaceChildren(...cardNodes.values());
    if (revealId) reveal(revealId);
    else if (focused?.dataset.action && !focused.isConnected) {
      list.querySelector<HTMLElement>(`[data-action="${focused.dataset.action}"]`)?.focus({preventScroll:true});
    }
  }

  function reconcileActiveReview(next: EnhancementCatalogWire) {
    if (!activeReview) return;
    const { itemId, preview } = activeReview;
    const cfg = next.items.find(item => item.id === itemId)?.configuration;
    if (next.host_epoch !== preview.host_epoch ||
        cfg?.status !== "ready" || cfg.editable_leaf_mode !== "single_leaf" ||
        !sameProfileTarget(cfg.target, preview.target) ||
        cfg.proposed_enabled !== preview.enabled) {
      clearReview();
    }
  }

  async function loadCatalog(changed?: string) {
    if (catalogAbort) return;
    const call = new AbortController();
    catalogAbort = call;
    nav.syncHeaderRefresh();
    try {
      const next = await readEnhancementsCatalog(mux, call.signal);
      if (call.signal.aborted) return;
      reconcileActiveReview(next);
      catalog = next;
      reconcileId = null;
      catalogError = undefined;
      if (!changed) localStatuses.clear();
      renderList();
    } catch (error) {
      if (call.signal.aborted) return;
      const rejection = error instanceof MuxCallError ? error : undefined;
      if (rejection?.kind === "unauthorized") {
        clearReview();
        catalog = null;
        catalogError = "enhancements.unauthorized";
        renderList();
      } else {
        catalogError = "enhancements.readFailed";
        if (changed) refreshActions(changed);
      }
    } finally {
      if (!call.signal.aborted) {
        catalogAbort = undefined;
        renderStatus();
        nav.syncHeaderRefresh();
      }
    }
  }

  function labels() {
    title.textContent = t("enhancements.title");
    core.summary.textContent = t("enhancements.coreEditionBannerTitle");
    core.body.textContent = t("enhancements.coreEditionBannerBody");
    copy.summary.textContent = t("enhancements.copyProfileTitle");
    copy.body.textContent = t("enhancements.copyProfileHint");
    ownerNotice.textContent = t("enhancements.ownerFenceNotice");
    renderStatus();
    renderList();
  }

  labels();
  const stopLocale = localeStore.subscribe(labels);
  void loadCatalog();

  return {
    reveal,
    get busy() { return !!catalogAbort || isMutationBusy(); },
    refresh: () => {
      if (!isMutationBusy()) void loadCatalog();
    },
    dispose() {
      catalogAbort?.abort();
      clearReview();
      stopLocale();
      panel.replaceChildren();
    },
  };
}
