import { icon } from "../../primitives/icon.ts";
import { moveMenuFocus } from "../../primitives/menu-navigation.ts";
import { sandboxLabels, t } from "../../kernel/i18n.ts";
import type { ProjectedPermission, SessionObservations } from "../../models/session-observations.ts";
import { sameWorkspace, type PermissionRule, type PermissionScope, type WorkbenchModelState, type WorkbenchController } from "../../models/session-store.ts";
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
    acknowledge: t("composer.permission.riskAcknowledge"),
    danger: true,
  }, onClose);
}

type Composer = WorkbenchModelState["draft"];
type Target = ProjectedPermission | Composer;
type Edit = PermissionMode | boolean | {action:"forget"; scope:PermissionScope};

type Policy = ProjectedPermission["value"];
type PermissionOption = HTMLButtonElement & {rule?: PermissionRule};

function sameDecision(a: PermissionRule, b: PermissionRule) {
  const x = a.scope, y = b.scope;
  return a.allow === b.allow && x.tool_name === y.tool_name && x.request_sha256 === y.request_sha256 &&
    x.workspace === y.workspace && x.sandbox === y.sandbox && x.target_revision === y.target_revision &&
    sameWorkspace(x.coordinates, y.coordinates);
}

function samePolicy(a: Policy, b: Policy) {
  return a === b || (a.sandbox === b.sandbox && a.preset === b.preset && a.approval === b.approval &&
    a.auto_review === b.auto_review && a.rules?.length === b.rules?.length &&
    (!a.rules || a.rules.every((rule, i) => sameDecision(rule, b.rules![i]!))));
}

export function createPermissionPresets(
  doc: Document,
  save: WorkbenchController["executeSessionCommand"],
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
  let defaultPermission: PermissionMode | null = null;
  let confirming: {dialog: HTMLDialogElement; policy: Target} | undefined;
  const currentTarget = () => session ? session.permission.getSnapshot() : composer;

  async function commit(current: Target, edit: Edit) {
    const draft = composer;
    if (!draft) return;
    draft.selectingPermission = true;
    render();
    updateSend();
    const command = typeof edit === "string" ? "rsi.permission.select"
      : typeof edit === "boolean" ? "rsi.permission.auto-review" : "rsi.permission.remember";
    await save(command, edit, "revision" in current ? current.revision : null);
    draft.selectingPermission = false;
    if (draft === composer) render();
    updateSend();
  }

  function dismiss() {
    menu.hidePopover();
    button.focus();
  }

  function choose(edit: Edit, selected = false) {
    const current = currentTarget();
    if (!current || (session && session.owner.getSnapshot() !== true)) return;
    dismiss();
    if (selected) return;
    if (edit !== "danger-full-access" && edit !== true) {
      void commit(current, edit);
      return;
    }
    const finish = (confirmed:boolean) => {
      if (confirming?.dialog !== dialog) return;
      confirming = undefined;
      if (confirmed && current === currentTarget()) void commit(current, edit);
    };
    const dialog = edit === true ? showConfirmation(doc, {
      action:"confirm-auto-review", title:t("composer.permission.autoTitle"),
      message:t("composer.permission.autoBody"), confirm:t("composer.permission.autoEnable"),
      acknowledge:t("composer.permission.autoAcknowledge"),
    }, finish) : confirmFullAccess(doc, false, finish);
    confirming = {dialog, policy:current};
  }

  function option(title:string, description:string, role:string, edit:Edit, checked = false) {
    const row = doc.createElement("button");
    row.type = "button";
    row.className = "rsi-permission-option";
    row.setAttribute("role", role);
    if (role !== "menuitem") row.setAttribute("aria-checked", String(checked));
    row.tabIndex = checked && role === "menuitemradio" ? 0 : -1;
    const label = doc.createElement("span");
    label.className = "rsi-permission-label";
    label.textContent = title;
    const detail = doc.createElement("span");
    detail.className = "rsi-permission-desc";
    detail.textContent = description;
    row.append(label, detail);
    row.onclick = () => {
      if (row.parentNode === menu) choose(edit, role === "menuitemradio" && checked);
    };
    menu.append(row);
    return row;
  }

  // An unrelated Session revision changes the command target without changing its choices.
  let displayed: {policy: Policy | undefined; enabled: boolean; preset: PermissionMode | null} | undefined;
  function populate(refresh = false) {
    const policy = session?.permission.getSnapshot()?.value;
    const enabled = !session || session.owner.getSnapshot() === true;
    if (!refresh && displayed?.enabled === enabled && (policy && displayed.policy
      ? samePolicy(displayed.policy, policy)
      : !session && displayed.preset === defaultPermission)) return;
    displayed = {policy, enabled, preset:defaultPermission};
    const focused = doc.activeElement?.parentNode === menu ? doc.activeElement as PermissionOption : undefined;
    menu.replaceChildren();
    let restore: HTMLButtonElement | undefined;
    let initial: HTMLButtonElement | undefined;
    for (const [mode, title, detail] of PERMISSION_PRESETS) {
      const checked = policy
        ? policy.sandbox === mode && (!policy.preset || policy.preset === mode) &&
          policy.approval === (mode === "danger-full-access" ? "never" : "ask")
        : session === undefined && defaultPermission === mode;
      const row = option(t(title), t(detail), "menuitemradio", mode, checked);
      if (!initial || checked) initial = row;
      row.dataset.permissionPreset = mode;
      row.disabled = !enabled;
      if (focused?.dataset.permissionPreset === mode) restore = row;
    }
    initial!.autofocus = true;
    if (policy && enabled && (policy.approval === "ask" || policy.auto_review)) {
      const auto = option(t(policy.auto_review ? "composer.permission.autoActive" : "composer.permission.auto"),
        t(policy.approval === "never" ? "composer.permission.autoPaused" : "composer.permission.autoDesc"),
        "menuitemcheckbox", !policy.auto_review, !!policy.auto_review);
      auto.dataset.action = "auto-review";
      if (focused?.dataset.action === "auto-review") restore = auto;
    }
    const rules = (enabled && policy?.rules) || [];
    const showRequest = rules.length > 1 && rules.some(rule => rule.scope.request_sha256 !== rules[0]!.scope.request_sha256);
    for (const rule of rules) {
      const {scope, allow} = rule;
      const {location, path} = scope.coordinates;
      const summary = [
        location.kind === "ssh" && location.target,
        rules.length > 1 && scope.target_revision && t("composer.permission.targetRevision", {revision:scope.target_revision}),
        path, scope.workspace, t(sandboxLabels[scope.sandbox]),
        showRequest && scope.request_sha256.slice(0, 10),
      ].filter(Boolean).join(" · ");
      const forget: PermissionOption = option(t(allow ? "composer.permission.forgetAllow" : "composer.permission.forgetDeny",
        {tool:scope.tool_name}), summary, "menuitem", {action:"forget", scope});
      forget.dataset.action = "forget-tool";
      forget.rule = rule;
      if (focused?.rule && sameDecision(focused.rule, rule)) restore = forget;
    }
    if (focused) (restore ?? initial!).focus();
  }

  function render(refresh = false) {
    const current = session?.permission.getSnapshot();
    const hidden = session ? !current : !composer;
    if (hidden !== button.hidden) button.hidden = hidden;
    if (hidden) return;
    const policy = current?.value;
    const sandbox = session ? policy?.sandbox : defaultPermission ?? undefined;
    const owner = session ? session.owner.getSnapshot() : true;
    const disabled = composer?.selectingPermission === true || owner === false;
    if (button.disabled !== disabled) button.disabled = disabled;
    const target = owner === false ? null : menu;
    const changed = button.dataset.permission !== sandbox || button.popoverTargetElement !== target;
    const reviewing = policy?.auto_review === true && policy.approval === "ask";
    if (!refresh && !changed && reviewing === (button.dataset.auto !== undefined)) return;
    if (changed) {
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
    const selected = sandbox ? t(sandboxLabels[sandbox]) : t("composer.permission.open");
    if (reviewing) button.dataset.auto = t("composer.permission.autoShort");
    else delete button.dataset.auto;
    caption.textContent = reviewing ? selected + " · " + t("composer.permission.auto") : selected;
    button.setAttribute("aria-label", sandbox ? t("composer.permissions") + " · " + caption.textContent : selected);
    button.title = owner === false ? t("composer.permission.readOnlyOwner") : caption.textContent;
  }
  function refreshLabels() {
    menu.setAttribute("aria-label", t("composer.permission.title"));
    if (menu.matches(":popover-open")) populate(true);
    render(true);
  }
  menu.onbeforetoggle = event => {
    if (event.newState === "open") {
      session?.requestOwner();
      menu.setAttribute("aria-label", t("composer.permission.title"));
      populate();
    } else {
      displayed = undefined;
      menu.replaceChildren();
    }
  };
  menu.onkeydown = event => {
    if (event.key === "Escape") {
      event.preventDefault();
      dismiss();
      return;
    }
    moveMenuFocus(event);
  };

  return {
    button, menu, refreshLabels,
    get confirmation() { return confirming?.dialog; },
    bind(next: SessionObservations | undefined, draft?: Composer, nextDefault: PermissionMode | null = null) {
      const current = next ? next.permission.getSnapshot() : draft;
      const changed = next !== session || (!next && draft !== composer);
      const close = changed || !current || next?.owner.getSnapshot() === false;
      if (close && menu.matches(":popover-open")) menu.hidePopover();
      if (confirming && (close || confirming.policy !== current)) {
        confirming.dialog.close();
        confirming = undefined;
      }
      session = next;
      composer = draft;
      defaultPermission = nextDefault;
      render();
      if (menu.matches(":popover-open")) populate();
    },
    dispose() {
      session = undefined;
      composer = undefined;
      defaultPermission = null;
      confirming?.dialog.remove();
      confirming = undefined;
    },
  };
}
