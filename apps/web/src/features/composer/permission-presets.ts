import { icon } from "../../primitives/icon.ts";
import { sandboxLabels, t } from "../../kernel/i18n.ts";
import type { ProjectedPermission, SessionObservations } from "../../models/session-observations.ts";
import type { CommandRevisionWire } from "../../models/session-store.ts";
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

export function createPermissionPresets(
  doc: Document,
  save: (mode: PermissionMode, revision: CommandRevisionWire) => Promise<boolean>,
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
  let saving: ProjectedPermission | undefined;
  let confirming: {dialog: HTMLDialogElement; policy: ProjectedPermission} | undefined;

  async function commit(current: ProjectedPermission, mode: PermissionMode) {
    saving = current;
    render();
    const accepted = await save(mode, current.revision);
    if (saving !== current) return;
    if (!accepted || current !== session?.permission.getSnapshot()) saving = undefined;
    render();
  }

  function choose(mode: PermissionMode, selected: boolean) {
    const current = session?.permission.getSnapshot();
    if (!current || session?.owner.getSnapshot() !== true) return;
    menu.hidePopover();
    button.focus();
    if (selected) return;
    if (mode !== "danger-full-access") {
      void commit(current, mode);
      return;
    }
    const dialog = confirmFullAccess(doc, false, confirmed => {
      confirming = undefined;
      if (confirmed && current === session?.permission.getSnapshot()) void commit(current, mode);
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
    button.hidden = !current;
    if (!current) return;
    const {sandbox, preset, approval} = current.value;
    const owner = session?.owner.getSnapshot();
    const selected = t(sandboxLabels[sandbox]);
    const target = owner === false ? null : menu;
    if (button.dataset.permission !== sandbox || button.popoverTargetElement !== target) {
      button.dataset.permission = sandbox;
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
    button.setAttribute("aria-label", t("composer.permissions") + " · " + selected);
    button.title = owner === false ? t("composer.permission.readOnlyOwner") : selected;
    button.disabled = saving !== undefined || owner === false;
    for (const {option, mode} of rows) {
      const checked = sandbox === mode && (!preset || preset === mode) &&
        approval === (mode === "danger-full-access" ? "never" : "ask");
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
    const index = rows.findIndex(({option}) => doc.activeElement === option);
    const target = event.key === "ArrowDown" ? (index + 1) % rows.length
      : event.key === "ArrowUp" ? (index + rows.length - 1) % rows.length
      : event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : -1;
    if (target < 0) return;
    event.preventDefault();
    rows[target]!.option.focus();
  };

  return {
    button, menu, refreshLabels,
    bind(next: SessionObservations | undefined) {
      const current = next?.permission.getSnapshot();
      if (current !== saving) saving = undefined;
      const dismiss = !current || next !== session || next?.owner.getSnapshot() === false;
      if (dismiss && menu.matches(":popover-open")) menu.hidePopover();
      if (confirming && (dismiss || confirming.policy !== current)) confirming.dialog.close();
      session = next;
      render();
      if (menu.matches(":popover-open") && !menu.contains(doc.activeElement)) focusSelection();
    },
    dispose() {
      session = undefined;
      saving = undefined;
      confirming?.dialog.remove();
    },
  };
}
