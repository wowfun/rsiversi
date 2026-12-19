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
) {
  const element = doc.createElement("details");
  element.className = "rsi-team-mode";
  element.hidden = true;
  const indicator = doc.createElement("span");
  indicator.className = "rsi-team-indicator";
  indicator.setAttribute("aria-hidden", "true");
  indicator.hidden = true;
  const badge = doc.createElement("span");
  badge.className = "rsi-team-badge";
  badge.setAttribute("aria-hidden", "true");
  const outlet = teamIcon?.mountOutlet(indicator, {
    visible: false, props: {size: 16}, fallback: () => icon(doc, "team"),
  });
  const summary = doc.createElement("summary");
  summary.id = "rsi-team-summary";
  const name = doc.createElement("span");
  const state = doc.createElement("span");
  summary.append(name, " ", state);
  const row = doc.createElement("label");
  const label = doc.createElement("span");
  const toggle = doc.createElement("input");
  toggle.type = "checkbox";
  toggle.setAttribute("role", "switch");
  toggle.dataset.action = "toggle-agent-team";
  toggle.setAttribute("aria-describedby", "rsi-team-explanation");
  const note = doc.createElement("p");
  note.id = "rsi-team-explanation";
  note.className = "rsi-muted-note";
  row.append(label, toggle);
  element.append(summary, row, note);

  let session: SessionObservations | undefined;
  let saving: ProjectedTeam | undefined;
  let dialog: HTMLDialogElement | undefined;

  function render() {
    const team = session?.team.getSnapshot();
    const enabled = team?.value.enabled === true;
    outlet?.show(enabled);
    badge.textContent = enabled ? t("team.badge") : "";
    if (enabled) selector.setAttribute("aria-describedby", summary.id);
    else selector.removeAttribute("aria-describedby");
    element.hidden = !team;
    if (!team) {
      element.open = false;
      dialog?.close();
      return;
    }
    const owner = session?.owner.getSnapshot();
    name.textContent = t("team.label");
    label.textContent = t("team.enable");
    state.textContent = t(team.value.enabled ? "team.on" : "team.off");
    note.textContent = t(owner === false ? "team.readonly" : "team.explanation");
    toggle.checked = team.value.enabled;
    toggle.disabled = owner !== true || saving !== undefined;
  }

  async function commit(team: ProjectedTeam) {
    saving = team;
    render();
    const accepted = await save(!team.value.enabled, team.revision);
    if (saving !== team) return;
    // A successful receipt can arrive before or after the saved projection.
    if (!accepted || session?.team.getSnapshot() !== team) saving = undefined;
    render();
  }

  function confirmDisable(team: ProjectedTeam) {
    menu.hidePopover();
    const origin = session;
    dialog = showConfirmation(doc, {
      action: "confirm-disable-team",
      title: t("team.disable"),
      message: t("team.disableNote"),
      confirm: t("team.confirm"),
    }, confirmed => {
      if (origin !== session) return;
      dialog = undefined;
      selector.focus();
      if (confirmed && session?.team.getSnapshot() === team) void commit(team);
    });
  }

  element.ontoggle = () => {
    if (!element.open || !session) return;
    session.requestOwner();
    if (!toggle.disabled) toggle.focus();
  };
  toggle.onchange = () => {
    const team = session?.team.getSnapshot();
    if (!team) return;
    toggle.checked = team.value.enabled;
    if (team.value.enabled && hasRequests()) confirmDisable(team);
    else void commit(team);
  };

  return {
    element,
    indicator,
    badge,
    get confirmation() { return dialog; },
    bind(next: SessionObservations | undefined) {
      if (session !== next) {
        session = next;
        saving = undefined;
        element.open = false;
        dialog?.close();
      }
      if (saving && session?.team.getSnapshot() !== saving) saving = undefined;
      render();
      if (element.open && doc.activeElement === summary && !toggle.disabled) toggle.focus();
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
