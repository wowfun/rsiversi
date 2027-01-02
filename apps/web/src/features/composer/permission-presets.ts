import { icon } from "../../primitives/icon.ts";
import { moveMenuFocus } from "../../primitives/menu-navigation.ts";
import { sandboxLabels, t } from "../../kernel/i18n.ts";
import type { ProjectedPermission, SessionObservations } from "../../models/session-observations.ts";
import { SESSION_API, sameWorkspace, type PermissionRule, type PermissionScope, type WorkbenchModelState, type WorkbenchController } from "../../models/session-store.ts";
import type { ModelRefWire, PermissionPolicy, PermissionPreset } from "../../models/setup-store.ts";
import type { PermissionConfirmationHost } from "./confirmation.ts";

export const PermissionModeRegistry = {
  "read-only": {label:sandboxLabels["read-only"], detail:"composer.permission.readOnlyDesc", icon:"shield-check"},
  "workspace-write": {label:sandboxLabels["workspace-write"], detail:"composer.permission.workspaceWriteDesc", icon:"shield-write"},
  auto: {label:"composer.permission.auto", detail:"composer.permission.autoDesc", icon:"shield-auto"},
  "danger-full-access": {label:sandboxLabels["danger-full-access"], detail:"composer.permission.fullAccessDesc", icon:"shield-alert"},
} as const;
export const permissionModes = Object.keys(PermissionModeRegistry) as PermissionPreset[];

type PermissionCatalog = {modes: PermissionPolicy[]; reviewer?: ModelRefWire};
type Composer = WorkbenchModelState["draft"];
type Target = ProjectedPermission | Composer;
type Edit = PermissionPreset | {action:"forget"; scope:PermissionScope};

type Policy = ProjectedPermission["value"];
type PermissionOption = HTMLElement & {rule?: PermissionRule};

function sameDecision(a: PermissionRule, b: PermissionRule) {
  const x = a.scope, y = b.scope;
  return a.allow === b.allow && x.tool_name === y.tool_name && x.request_sha256 === y.request_sha256 &&
    x.workspace === y.workspace && x.sandbox === y.sandbox && x.target_revision === y.target_revision &&
    sameWorkspace(x.coordinates, y.coordinates);
}

function samePolicy(a: Policy, b: Policy) {
  return a === b || (a.sandbox === b.sandbox && a.preset === b.preset && a.approval === b.approval &&
    a.rules?.length === b.rules?.length &&
    (!a.rules || a.rules.every((rule, i) => sameDecision(rule, b.rules![i]!))));
}

export function createPermissionPresets(
  doc: Document,
  controller: Pick<WorkbenchController, "setup" | "mux" | "executeSessionCommand">,
  updateSend: () => void,
  confirmations: PermissionConfirmationHost,
) {
  const {setup} = controller;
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
  let defaultPermission: PermissionPreset | null = null;
  let autoEnabled: boolean | undefined;
  let catalog: PermissionCatalog | undefined;
  let loading: AbortController | undefined;
  let confirming: {dialog: HTMLDialogElement; policy: Target} | undefined;
  const currentTarget = () => session ? session.permission.getSnapshot() : composer;

  async function commit(current: Target, edit: Edit, remember = false) {
    const draft = composer;
    if (!draft) return;
    draft.selectingPermission = true;
    render();
    updateSend();
    const command = typeof edit === "string" ? "rsi.permission.select" : "rsi.permission.remember";
    const scope = remember && setup.store.getSnapshot().agentSettingsVersion?.scope_id;
    const applied = await controller.executeSessionCommand(command, edit, "revision" in current ? current.revision : null);
    if (applied && scope && scope === setup.store.getSnapshot().agentSettingsVersion?.scope_id && typeof edit === "string") {
      void setup.skipConfirmation(edit);
    }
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
    const reviewer = session ? catalog?.reviewer : null;
    dismiss();
    if (selected) return;
    if (edit !== "danger-full-access" && edit !== "auto") {
      void commit(current, edit);
      return;
    }
    const dialog = confirmations.ask(edit, "session", reviewer, remember => {
      confirming = undefined;
      if (current === currentTarget()) void commit(current, edit, remember);
    });
    if (dialog) {
      confirming = {dialog, policy:current};
      dialog.addEventListener("close", () => {
        if (confirming?.dialog === dialog) confirming = undefined;
      }, {once:true});
    }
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
    if (edit === "auto") {
      const exp = doc.createElement("span");
      exp.textContent = "EXP";
      exp.className = "rsi-exp-badge";
      label.append(exp);
    }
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

  function message(text:string) {
    const note = menu.firstElementChild;
    if (note) {
      note.textContent = text;
      return;
    }
    const status = doc.createElement("span");
    status.setAttribute("role", "status");
    status.tabIndex = -1;
    status.autofocus = true;
    status.textContent = text;
    menu.append(status);
  }

  async function loadCatalog(target: string) {
    loading = new AbortController();
    const {signal} = loading;
    try {
      setup.watchAutoReview();
      const result = await controller.mux.call<{target:string; body:PermissionCatalog}>(
        `/api/v2/${SESSION_API}/permission/catalog/1/read`, {target,input:null},signal);
      if (signal.aborted) return;
      catalog = result.body;
      populate();
    } catch {
      if (!signal.aborted) message(t("composer.permission.catalogError"));
    }
  }

  // A revision can advance without changing the options or the focused rule.
  let displayed: Policy | undefined;
  function populate(refresh = false) {
    const policy = session?.permission.getSnapshot()?.value;
    if (session && !catalog) {
      if (!loading) {
        message(t("workspace.loading"));
        if (session.owner.getSnapshot() === true) void loadCatalog(session.target);
        else session.requestOwner();
      }
      return;
    }
    if (!refresh && policy && displayed && samePolicy(displayed, policy)) return;
    displayed = policy;
    const focused = doc.activeElement?.parentNode === menu ? doc.activeElement as PermissionOption : undefined;
    menu.replaceChildren();
    let restore: HTMLElement | undefined;
    let initial: HTMLButtonElement | undefined;
    // A Session catalog may arrive before the first settings update.
    const allowAuto = autoEnabled ?? Boolean(catalog);
    for (const mode of permissionModes) {
      if (mode === "auto" && !allowAuto) continue;
      if (catalog && !catalog.modes.some(item => item.preset === mode)) continue;
      const {label, detail, icon:glyph} = PermissionModeRegistry[mode];
      const checked = policy
        ? mode === "auto" ? policy.preset === "auto"
          : policy.sandbox === mode && (!policy.preset || policy.preset === mode) &&
            policy.approval === (mode === "danger-full-access" ? "never" : "ask")
        : session === undefined && defaultPermission === mode;
      const row = option(t(label), t(detail), "menuitemradio", mode, checked);
      row.prepend(icon(doc, glyph));
      if (!initial || checked) initial = row;
      row.dataset.permissionPreset = mode;
      if (focused?.dataset.permissionPreset === mode) restore = row;
    }
    if (initial) {
      initial.autofocus = true;
      initial.tabIndex = 0;
    }
    const rules = policy?.rules ?? [];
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
    if (focused) (restore ?? initial)?.focus();
  }

  function render(refresh = false) {
    const current = session?.permission.getSnapshot();
    const hidden = session ? !current : !composer;
    if (hidden !== button.hidden) button.hidden = hidden;
    if (hidden) return;
    const policy = current?.value;
    const preset = session ? policy?.preset === "auto" ? "auto" : policy?.sandbox : defaultPermission ?? undefined;
    const owner = session ? session.owner.getSnapshot() : true;
    const disabled = composer?.selectingPermission === true || owner === false;
    if (button.disabled !== disabled) button.disabled = disabled;
    const target = owner === false ? null : menu;
    const changed = button.dataset.permission !== preset || button.popoverTargetElement !== target;
    if (!refresh && !changed) return;
    if (changed) {
      if (preset) button.dataset.permission = preset;
      else delete button.dataset.permission;
      button.popoverTargetElement = target;
      if (target) {
        button.setAttribute("aria-haspopup", "menu");
        button.replaceChildren(icon(doc, preset ? PermissionModeRegistry[preset].icon : "shield", "medium"), caption, chevron);
      } else {
        button.removeAttribute("aria-haspopup");
        button.replaceChildren(caption);
      }
    }
    const selected = preset ? t(PermissionModeRegistry[preset].label) : t("composer.permission.open");
    caption.textContent = selected;
    button.setAttribute("aria-label", preset ? t("composer.permissions") + " · " + caption.textContent : selected);
    button.title = owner === false ? t("composer.permission.readOnlyOwner") : caption.textContent;
  }
  function refreshLabels() {
    menu.setAttribute("aria-label", t("composer.permission.title"));
    if (menu.matches(":popover-open")) populate(true);
    render(true);
  }
  menu.onbeforetoggle = event => {
    if (event.newState === "open") {
      if (!session) setup.watchAutoReview();
      menu.setAttribute("aria-label", t("composer.permission.title"));
      populate();
    } else {
      loading?.abort();
      loading = undefined;
      catalog = undefined;
      displayed = undefined;
      menu.replaceChildren();
    }
  };
  menu.onkeydown = event => {
    if (event.key === "Escape" || event.key === "Tab") {
      if (event.key === "Escape") event.preventDefault();
      dismiss();
      return;
    }
    moveMenuFocus(event);
  };

  return {
    button, menu, refreshLabels,
    get confirmation() { return confirming?.dialog; },
    bind(next: SessionObservations | undefined, draft?: Composer, nextDefault: PermissionPreset | null = null) {
      const current = next ? next.permission.getSnapshot() : draft;
      const changed = next !== session || (!next && draft !== composer);
      const close = changed || !current || next?.owner.getSnapshot() === false;
      const enabled = setup.autoReview.getSnapshot()?.value.enabled;
      const switchChanged = autoEnabled !== enabled;
      const staleCatalog = next && switchChanged && autoEnabled !== undefined;
      if ((close || staleCatalog) && menu.matches(":popover-open")) menu.hidePopover();
      if (confirming && (close || confirming.policy !== current || (!next && nextDefault !== defaultPermission))) {
        confirmations.cancel(confirming.dialog);
        confirming = undefined;
      }
      const updateOptions = next !== undefined || switchChanged || defaultPermission !== nextDefault;
      session = next;
      composer = draft;
      defaultPermission = nextDefault;
      autoEnabled = enabled;
      render();
      if (updateOptions && menu.matches(":popover-open")) populate(switchChanged && !enabled);
    },
    dispose() {
      session = undefined;
      composer = undefined;
      defaultPermission = null;
      loading?.abort();
      confirmations.cancel(confirming?.dialog);
      confirming = undefined;
    },
  };
}
