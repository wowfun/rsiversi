import type { SlotAuthorityHandle } from "../../kernel/slots.ts";
import { icon } from "../../primitives/icon.ts";
import { showConfirmation } from "./confirmation.ts";
import { t } from "../../kernel/i18n.ts";
import type { ProjectedTeam, SessionObservations } from "../../models/session-observations.ts";
import type { CommandRevisionWire } from "../../models/session-store.ts";

export function createTeamMode(
  doc: Document,
  selector: HTMLButtonElement,
  menu: HTMLElement,
  teamIcon: SlotAuthorityHandle | undefined,
  hasRequests: () => boolean,
  save: (enabled: boolean, revision: CommandRevisionWire) => Promise<boolean>,
  onOpenPane?: (origin: HTMLElement, title: string, pane: HTMLElement, focusTarget: () => HTMLElement | null) => void,
) {
  const cell = doc.createElement("button");
  cell.type = "button";
  cell.setAttribute("role", "menuitem");
  cell.className = "rsi-model-cell rsi-team-cell";
  cell.dataset.modelMenuPane = "agent-team";
  cell.hidden = true;
  const name = doc.createElement("span");
  name.className = "rsi-model-cell-label";
  const state = doc.createElement("span");
  state.className = "rsi-model-cell-value";
  const chevron = icon(doc, "chevron-right");
  chevron.classList.add("rsi-model-cell-chevron");
  cell.append(name, state, chevron);

  const pane = doc.createElement("div");
  pane.className = "rsi-team-pane";
  const row = doc.createElement("label");
  row.className = "rsi-team-row";
  const label = doc.createElement("span");
  label.className = "rsi-team-row-label";
  const toggle = doc.createElement("input");
  toggle.type = "checkbox";
  toggle.setAttribute("role", "switch");
  toggle.dataset.action = "toggle-agent-team";
  toggle.setAttribute("aria-describedby", "rsi-team-explanation");
  const note = doc.createElement("p");
  note.id = "rsi-team-explanation";
  note.className = "rsi-team-desc";
  row.append(label, toggle);
  pane.append(row, note);

  const indicator = doc.createElement("span");
  indicator.className = "rsi-team-indicator";
  indicator.setAttribute("aria-hidden", "true");
  indicator.hidden = true;
  const badge = doc.createElement("span");
  badge.className = "rsi-team-badge";
  badge.setAttribute("aria-hidden", "true");
  const outlet = teamIcon?.mountOutlet(indicator, {
    visible: false, props: {size: 16}, fallback: () => icon(doc, "agents-outline"),
  });

  let session: SessionObservations | undefined;
  let pending: ProjectedTeam | undefined;
  let dialog: HTMLDialogElement | undefined;

  function sync(refreshLabels = false) {
    const team = session?.team.getSnapshot();
    const hidden = !team;
    const enabled = team?.value.enabled === true;
    if (refreshLabels || cell.hidden !== hidden || toggle.checked !== enabled) {
      if (hidden && (pane.isConnected || doc.activeElement === cell)) menu.hidePopover();
      cell.hidden = hidden;
      toggle.checked = enabled;
      outlet?.show(enabled);
      badge.textContent = enabled ? t("team.badge") : "";
      selector.classList.toggle("is-team-mode", enabled);
      if (enabled) selector.setAttribute("aria-description", t("team.label"));
      else selector.removeAttribute("aria-description");
      if (team) {
        name.textContent = t("team.label");
        label.textContent = t("team.enable");
        state.textContent = t(enabled ? "team.on" : "team.off");
      }
    }
    if (!team) return;
    const owner = session?.owner.getSnapshot();
    const hint = t(owner === false ? "common.ownerOnly" : "team.explanation");
    if (note.textContent !== hint) note.textContent = hint;
    const disabled = owner !== true || !!pending;
    if (toggle.disabled !== disabled) toggle.disabled = disabled;
  }

  async function commit(team: ProjectedTeam) {
    pending = team;
    sync();
    let accepted = false;
    try {
      accepted = await save(!team.value.enabled, team.revision);
    } finally {
      if (pending === team && (!accepted || session?.team.getSnapshot() !== team)) {
        pending = undefined;
        sync();
      }
    }
  }

  function confirmDisable(team: ProjectedTeam) {
    menu.hidePopover();
    pending = team;
    const confirmation = dialog = showConfirmation(doc, {
      action: "confirm-disable-team",
      title: t("team.disable"),
      message: t("team.disableNote"),
      confirm: t("team.confirm"),
    }, confirmed => {
      if (dialog !== confirmation) return;
      dialog = undefined;
      pending = undefined;
      sync();
      selector.focus();
      if (confirmed && !toggle.disabled && session?.team.getSnapshot() === team) void commit(team);
    });
    sync();
  }

  cell.onclick = () => {
    if (!session) return;
    session.requestOwner();
    sync();
    onOpenPane?.(cell, t("team.label"), pane, () => (!toggle.disabled ? toggle : null));
  };

  toggle.onchange = () => {
    const team = session?.team.getSnapshot();
    if (!team) return;
    toggle.checked = team.value.enabled;
    if (toggle.disabled) return;
    if (team.value.enabled && hasRequests()) confirmDisable(team);
    else void commit(team);
  };

  return {
    element: cell,
    pane,
    indicator,
    badge,
    get confirmation() { return dialog; },
    bind(next: SessionObservations | undefined) {
      if (session !== next || (pending && next?.team.getSnapshot() !== pending)
          || (dialog && next?.owner.getSnapshot() !== true)) {
        session = next;
        pending = undefined;
        const previous = dialog;
        dialog = undefined;
        previous?.close();
      }
      sync();
      if (pane.isConnected && doc.activeElement === pane && !toggle.disabled) toggle.focus();
    },
    render() { sync(true); },
    dispose() {
      outlet?.dispose();
      session = undefined;
      pending = undefined;
      dialog?.remove();
      dialog = undefined;
    },
  };
}
