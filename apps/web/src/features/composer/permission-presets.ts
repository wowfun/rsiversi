import { icon } from "../../primitives/icon.ts";
import { sandboxLabels, t } from "../../kernel/i18n.ts";
import type { ProjectedPermission, SessionObservations } from "../../models/session-observations.ts";
import type { CommandRevisionWire, WorkbenchModelState } from "../../models/session-store.ts";
import type { PermissionMode } from "../../models/setup-store.ts";
import { showConfirmation } from "./confirmation.ts";

export const PERMISSION_PRESETS = [
  ["read-only", sandboxLabels["read-only"], "composer.permission.readOnlyDesc"],
  ["workspace-write", sandboxLabels["workspace-write"], "composer.permission.workspaceWriteDesc"],
  ["danger-full-access", sandboxLabels["danger-full-access"], "composer.permission.fullAccessDesc"],
] as const;

export function confirmFullAccess(doc: Document, future: boolean, onClose: (confirmed:boolean) => void) {
  return showConfirmation(doc, {
    action: "confirm-full-access",
    title: t(future ? "settings.permission.riskTitle" : "composer.permission.riskTitle"),
    message: t(future ? "settings.permission.riskBody" : "composer.permission.riskBody"),
    confirm: t("composer.permission.riskConfirm"),
    danger: true,
  }, onClose);
}

type Composer = WorkbenchModelState["draft"];
type Target = ProjectedPermission | Composer;

export function createPermissionPresets(
  doc: Document,
  save: (mode: PermissionMode, revision: CommandRevisionWire | null) => Promise<boolean>,
  updateSend: () => void,
) {
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn-ghost rsi-permission-trigger";
  button.dataset.action = "permission-options";
  button.hidden = true;
  const caption = doc.createElement("span");
  const chevron = icon(doc, "chevron-down");
  const menu = doc.createElement("div");
  menu.className = "rsi-permission-menu";
  menu.popover = "auto";
  menu.setAttribute("role", "menu");
  let session: SessionObservations | undefined;
  let composer: Composer | undefined;
  let confirming: {dialog: HTMLDialogElement; policy: Target} | undefined;
  const currentTarget = () => session ? session.permission.getSnapshot() : composer;

  async function commit(current: Target, mode: PermissionMode) {
    const draft = composer;
    if (!draft) return;
    draft.selectingPermission = true;
    render();
    updateSend();
    await save(mode, "revision" in current ? current.revision : null);
    draft.selectingPermission = false;
    if (draft === composer) {
      render();
      updateSend();
    }
  }

  function dismiss() {
    menu.hidePopover();
    button.focus();
  }

  function choose(mode: PermissionMode, selected: boolean) {
    const current = currentTarget();
    if (!current || (session && session.owner.getSnapshot() !== true)) return;
    dismiss();
    if (selected) return;
    if (mode !== "danger-full-access") {
      void commit(current, mode);
      return;
    }
    const dialog = confirmFullAccess(doc, false, confirmed => {
      confirming = undefined;
      if (confirmed && current === currentTarget()) void commit(current, mode);
    });
    confirming = {dialog, policy:current};
  }

  function addOption([mode, labelKey, detailKey]: typeof PERMISSION_PRESETS[number]) {
    const option = doc.createElement("button");
    option.type = "button";
    option.className = "rsi-permission-option";
    option.setAttribute("role", "menuitemradio");
    option.dataset.permissionPreset = mode;
    const label = doc.createElement("span");
    label.className = "rsi-permission-label";
    const detail = doc.createElement("span");
    detail.className = "rsi-permission-desc";
    option.append(label, detail);
    option.onclick = () => choose(mode, option.ariaChecked === "true");
    menu.append(option);
    return {option, mode, label, labelKey, detail, detailKey};
  }
  let rows: ReturnType<typeof addOption>[] = [];

  function render() {
    const current = session?.permission.getSnapshot();
    button.hidden = session ? !current : !composer;
    if (button.hidden) return;
    const policy = current?.value;
    const sandbox = policy?.sandbox;
    const owner = session ? session.owner.getSnapshot() : true;
    const selected = sandbox ? t(sandboxLabels[sandbox]) : t("composer.permission.open");
    const target = owner === false ? null : menu;
    if (button.dataset.permission !== sandbox || button.popoverTargetElement !== target) {
      if (sandbox) button.dataset.permission = sandbox;
      else delete button.dataset.permission;
      button.popoverTargetElement = target;
      if (target) {
        button.setAttribute("aria-haspopup", "menu");
        const glyph = sandbox === "read-only" ? "eye" : sandbox === "danger-full-access" ? "shield-alert" : "shield";
        button.replaceChildren(icon(doc, glyph), caption, chevron);
      } else {
        button.removeAttribute("aria-haspopup");
        button.replaceChildren(caption);
      }
    }
    caption.textContent = selected;
    button.setAttribute("aria-label", sandbox ? t("composer.permissions") + " · " + selected : selected);
    button.title = owner === false ? t("composer.permission.readOnlyOwner") : selected;
    button.disabled = composer?.selectingPermission === true || owner === false;
    for (const {option, mode} of rows) {
      const checked = policy?.sandbox === mode && (!policy.preset || policy.preset === mode) &&
        policy.approval === (mode === "danger-full-access" ? "never" : "ask");
      option.setAttribute("aria-checked", String(checked));
      option.disabled = owner !== true;
      option.tabIndex = checked ? 0 : -1;
    }
  }
  function refreshLabels() {
    menu.setAttribute("aria-label", t("composer.permission.title"));
    for (const {label, labelKey, detail, detailKey} of rows) {
      label.textContent = t(labelKey);
      detail.textContent = t(detailKey);
    }
    render();
  }
  function focusSelection() {
    (rows.find(({option}) => option.tabIndex === 0) ?? rows[0])!.option.focus();
  }
  menu.onbeforetoggle = event => {
    if (event.newState === "open") {
      session?.requestOwner();
      rows = PERMISSION_PRESETS.map(addOption);
      refreshLabels();
    } else {
      menu.replaceChildren();
      rows.length = 0;
    }
  };
  menu.ontoggle = () => {
    if (menu.matches(":popover-open")) focusSelection();
  };
  menu.onkeydown = event => {
    if (event.key === "Escape") {
      event.preventDefault();
      dismiss();
      return;
    }
    const index = rows.findIndex(({option}) => doc.activeElement === option);
    const target = event.key === "ArrowDown" ? (index + 1) % rows.length
      : event.key === "ArrowUp" ? (index + rows.length - 1) % rows.length
      : event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : -1;
    if (target < 0) return;
    event.preventDefault();
    const {option} = rows[target]!;
    option.focus({preventScroll:true});
    option.scrollIntoView({block:"nearest"});
  };

  return {
    button, menu, refreshLabels,
    bind(next: SessionObservations | undefined, draft?: Composer) {
      const current = next ? next.permission.getSnapshot() : draft;
      const changed = next !== session || (!next && draft !== composer);
      const close = changed || !current || next?.owner.getSnapshot() === false;
      if (close && menu.matches(":popover-open")) menu.hidePopover();
      if (confirming && (close || confirming.policy !== current)) confirming.dialog.close();
      session = next;
      composer = draft;
      render();
      if (menu.matches(":popover-open") && !menu.contains(doc.activeElement)) focusSelection();
    },
    dispose() {
      session = undefined;
      composer = undefined;
      confirming?.dialog.remove();
    },
  };
}
