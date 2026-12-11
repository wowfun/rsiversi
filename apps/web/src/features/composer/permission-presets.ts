import { t } from "../../kernel/i18n.ts";
import type { SandboxMode } from "../../models/session-store.ts";

export type PermissionPresetId = "read-only" | "workspace-write" | "danger-full-access";

export interface PermissionPresetDefinition {
  id: PermissionPresetId;
  sandbox: Exclude<SandboxMode, "">;
  requireApproval: boolean;
  labelKey: string;
  descKey: string;
  highRisk: boolean;
}

export const PERMISSION_PRESETS: readonly PermissionPresetDefinition[] = [
  {
    id: "read-only",
    sandbox: "read-only",
    requireApproval: true,
    labelKey: "composer.permission.readOnly",
    descKey: "composer.permission.readOnlyDesc",
    highRisk: false,
  },
  {
    id: "workspace-write",
    sandbox: "workspace-write",
    requireApproval: true,
    labelKey: "composer.permission.workspaceWrite",
    descKey: "composer.permission.workspaceWriteDesc",
    highRisk: false,
  },
  {
    id: "danger-full-access",
    sandbox: "danger-full-access",
    requireApproval: false,
    labelKey: "composer.permission.fullAccess",
    descKey: "composer.permission.fullAccessDesc",
    highRisk: true,
  },
];

export interface PermissionPresetsController {
  readonly menu: HTMLDivElement;
  readonly riskDialog: HTMLDialogElement;
  openMenu(): void;
  closeMenu(): void;
  selectPreset(presetId: PermissionPresetId): void;
  sync(currentMode: SandboxMode): void;
  refreshLabels(): void;
  dispose(): void;
}

export interface PermissionPresetsOptions {
  doc: Document;
  onApply: (sandbox: Exclude<SandboxMode, "">, requireApproval: boolean) => void;
}

/**
 * Interactive `PermissionPresets` popover menu paired with a native modal `<dialog>`
 * risk confirmation before enabling `Full access` (`danger-full-access`).
 */
export function createPermissionPresets(options: PermissionPresetsOptions): PermissionPresetsController {
  const { doc, onApply } = options;

  const menu = doc.createElement("div");
  menu.className = "rsi-permission-menu";
  menu.setAttribute("popover", "auto");
  menu.setAttribute("role", "menu");

  const riskDialog = doc.createElement("dialog");
  riskDialog.className = "rsi-modal rsi-risk-dialog";
  const riskTitle = doc.createElement("h1");
  riskTitle.id = "rsi-risk-dialog-title";
  const riskBody = doc.createElement("p");
  riskBody.className = "rsi-muted-note";
  const riskForm = doc.createElement("form");
  riskForm.method = "dialog";
  riskForm.className = "rsi-dialog-actions";
  const riskCancelBtn = doc.createElement("button");
  riskCancelBtn.type = "submit";
  riskCancelBtn.value = "cancel";
  riskCancelBtn.className = "rsi-btn-ghost";
  riskCancelBtn.autofocus = true;
  const riskConfirmBtn = doc.createElement("button");
  riskConfirmBtn.type = "submit";
  riskConfirmBtn.value = "confirm";
  riskConfirmBtn.className = "rsi-btn-danger";
  riskConfirmBtn.dataset.action = "confirm-full-access";
  riskForm.append(riskCancelBtn, riskConfirmBtn);
  riskDialog.setAttribute("aria-labelledby", riskTitle.id);
  riskDialog.append(riskTitle, riskBody, riskForm);

  let currentSandbox: SandboxMode = "";
  let pendingHighRisk: PermissionPresetDefinition | null = null;
  let menuOpen = false;

  riskDialog.addEventListener("close", () => {
    const decision = riskDialog.returnValue;
    riskDialog.returnValue = "";
    const target = pendingHighRisk;
    pendingHighRisk = null;
    riskDialog.remove();
    if (decision === "confirm" && target) {
      currentSandbox = target.sandbox;
      onApply(target.sandbox, target.requireApproval);
      if (menuOpen) renderMenu();
    }
  });

  menu.addEventListener("beforetoggle", event => {
    const toggleEvent = event as ToggleEvent;
    if (toggleEvent.newState === "open") {
      menuOpen = true;
      renderMenu();
    } else {
      menuOpen = false;
      menu.replaceChildren();
    }
  });

  function hideMenu(): void {
    menuOpen = false;
    try {
      if (typeof menu.hidePopover === "function" && menu.matches(":popover-open")) {
        menu.hidePopover();
      } else {
        menu.hidden = true;
      }
    } catch {
      menu.hidden = true;
    }
    menu.replaceChildren();
    menu.remove();
  }

  function showMenu(): void {
    menuOpen = true;
    renderMenu();
    menu.hidden = false;
    if (!menu.isConnected) doc.body.append(menu);
    try {
      if (typeof menu.showPopover === "function") {
        menu.showPopover();
      }
    } catch {
      // Synthetic DOM environments fall back to `hidden = false`.
    }
  }

  function selectPreset(presetId: PermissionPresetId): void {
    const preset = PERMISSION_PRESETS.find(item => item.id === presetId);
    if (!preset) return;
    hideMenu();
    if (preset.highRisk && currentSandbox !== preset.sandbox) {
      pendingHighRisk = preset;
      refreshRiskDialogText();
      if (!riskDialog.isConnected) doc.body.append(riskDialog);
      if (typeof riskDialog.showModal === "function") {
        riskDialog.showModal();
      } else {
        riskDialog.setAttribute("open", "");
      }
      riskCancelBtn.focus();
      return;
    }
    currentSandbox = preset.sandbox;
    onApply(preset.sandbox, preset.requireApproval);
  }

  function refreshRiskDialogText(): void {
    riskTitle.textContent = t("composer.permission.riskTitle");
    riskBody.textContent = t("composer.permission.riskBody");
    riskCancelBtn.textContent = t("common.cancel");
    riskConfirmBtn.textContent = t("composer.permission.riskConfirm");
  }

  function renderMenu(): void {
    menu.setAttribute("aria-label", t("composer.permission.title"));
    menu.replaceChildren();
    for (const preset of PERMISSION_PRESETS) {
      const btn = doc.createElement("button");
      btn.type = "button";
      btn.className = "rsi-permission-option";
      btn.setAttribute("role", "menuitemradio");
      const checked = currentSandbox === preset.sandbox || (!currentSandbox && preset.id === "workspace-write");
      btn.setAttribute("aria-checked", String(checked));
      btn.classList.toggle("is-active", checked);
      btn.dataset.permissionPreset = preset.id;

      const label = doc.createElement("span");
      label.className = "rsi-permission-label";
      label.textContent = t(preset.labelKey);
      const desc = doc.createElement("span");
      desc.className = "rsi-permission-desc";
      desc.textContent = t(preset.descKey);
      btn.append(label, desc);
      btn.addEventListener("click", () => selectPreset(preset.id));
      menu.append(btn);
    }
  }

  function refreshLabels(): void {
    refreshRiskDialogText();
    menu.setAttribute("aria-label", t("composer.permission.title"));
    if (menuOpen) renderMenu();
  }
  refreshRiskDialogText();
  menu.setAttribute("aria-label", t("composer.permission.title"));

  return {
    menu,
    riskDialog,
    openMenu: showMenu,
    closeMenu: hideMenu,
    selectPreset,
    sync(mode: SandboxMode) {
      currentSandbox = mode;
      if (menuOpen) renderMenu();
    },
    refreshLabels,
    dispose() {
      hideMenu();
      if (riskDialog.open) {
        try {
          riskDialog.close();
        } catch {
          riskDialog.removeAttribute("open");
        }
      }
      menu.remove();
      riskDialog.remove();
    },
  };
}
