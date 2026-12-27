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
  let saving: ProjectedTeam | undefined;
  let dialog: HTMLDialogElement | undefined;

  function render() {
    const team = session?.team.getSnapshot();
    const enabled = team?.value.enabled === true;
    outlet?.show(enabled);
    badge.textContent = enabled ? t("team.badge") : "";
    selector.classList.toggle("is-team-mode", enabled);
    if (enabled) selector.setAttribute("aria-describedby", "rsi-team-summary");
    else selector.removeAttribute("aria-describedby");
    cell.hidden = !team;
    if (!team) {
      dialog?.close();
      return;
    }
    const owner = session?.owner.getSnapshot();
    name.id = "rsi-team-summary";
    name.textContent = t("team.label");
    label.textContent = t("team.enable");
    state.textContent = t(team.value.enabled ? "team.on" : "team.off");
    note.textContent = t(owner === false ? "team.readonly" : "team.explanation");
    toggle.checked = team.value.enabled;
    toggle.disabled = owner !== true || !!saving || !!dialog;
  }

  async function commit(team: ProjectedTeam) {
    saving = team;
    render();
    let accepted = false;
    try {
      accepted = await save(!team.value.enabled, team.revision);
    } finally {
      if (saving === team && (!accepted || session?.team.getSnapshot() !== team)) {
        saving = undefined;
        render();
      }
    }
  }

  function confirmDisable(team: ProjectedTeam) {
    menu.hidePopover();
    const origin = session;
    const confirmation = dialog = showConfirmation(doc, {
      action: "confirm-disable-team",
      title: t("team.disable"),
      message: t("team.disableNote"),
      confirm: t("team.confirm"),
    }, confirmed => {
      if (dialog !== confirmation) return;
      dialog = undefined;
      render();
      if (origin !== session) return;
      selector.focus();
      if (confirmed && !toggle.disabled && session?.team.getSnapshot() === team) void commit(team);
    });
    render();
  }

  cell.onclick = () => {
    if (!session) return;
    session.requestOwner();
    render();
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
      if (session !== next) {
        session = next;
        saving = undefined;
        dialog?.close();
        dialog = undefined;
      }
      if (saving && session?.team.getSnapshot() !== saving) saving = undefined;
      render();
      if (pane.isConnected && doc.activeElement === pane && !toggle.disabled) toggle.focus();
    },
    render,
    dispose() {
      outlet?.dispose();
      session = undefined;
      saving = undefined;
      dialog?.remove();
      dialog = undefined;
    },
  };
}

export function createTeamCommandRow(doc: Document, enabled: boolean, dismiss: () => void) {
  const row = doc.createElement("div");
  row.className = "rsi-team-command";
  row.setAttribute("role", "status");
  const close = doc.createElement("button");
  close.type = "button";
  close.className = "rsi-btn-ghost";
  close.setAttribute("aria-label", t("card.dismiss"));
  close.append(icon(doc, "close"));
  close.onclick = dismiss;
  row.append(icon(doc, "team"), t(enabled ? "team.enabled" : "team.disabled"), close);
  return row;
}
