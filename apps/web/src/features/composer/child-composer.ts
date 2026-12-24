import { icon } from "../../primitives/icon.ts";
import { t } from "../../kernel/i18n.ts";
import type { WorkbenchController } from "../../models/session-store.ts";
import { modelDisplayName, modelRouteKey, type ModelRefWire } from "../../models/setup-store.ts";
import { createSearchableModelPicker } from "./model-selection.ts";

export interface ChildComposerStats {
  readonly turns: number;
  readonly steps: number;
  readonly tokens: number;
  readonly tps?: number;
}

export function createChildComposer(doc: Document, controller: WorkbenchController, target: string) {
  const {draft, edit, send, stop} = controller.childReply(target);
  const form = doc.createElement("form");
  form.className = "rsi-child-composer";
  const card = doc.createElement("div");
  card.className = "rsi-child-composer-card";
  const input = doc.createElement("textarea");
  input.placeholder = t("composer.placeholder");
  input.setAttribute("aria-label", t("childChat.prompt"));
  input.rows = 1;
  const status = doc.createElement("p");
  status.className = "rsi-child-composer-status";
  status.setAttribute("role", "status");

  function action(label: string) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.textContent = label;
    return button;
  }
  const plus = doc.createElement("span");
  plus.className = "rsi-composer-icon rsi-child-plus";
  plus.setAttribute("aria-hidden", "true");
  plus.append(icon(doc, "add"));

  const model = doc.createElement("button");
  model.type = "button";
  model.className = "rsi-btn-ghost rsi-child-model-trigger";
  const modelText = doc.createElement("span");
  const modelChevron = icon(doc, "chevron-down");
  model.append(modelText, modelChevron);

  const rightGroup = doc.createElement("div");
  rightGroup.className = "rsi-child-composer-right";

  const usageGlyph = doc.createElement("span");
  usageGlyph.className = "rsi-child-usage-glyph";
  usageGlyph.setAttribute("aria-hidden", "true");
  usageGlyph.append(icon(doc, "tokens"), icon(doc, "chevron-down"));

  const cancel = action(t("composer.cancel"));
  const submit = action("");
  submit.title = t("composer.send");
  submit.setAttribute("aria-label", submit.title);
  submit.append(icon(doc,"arrow-up"));
  submit.type = "submit";
  submit.className = "rsi-composer-icon rsi-send";
  rightGroup.append(usageGlyph, cancel, submit);

  const actions = doc.createElement("div");
  actions.className = "rsi-child-composer-bar";
  actions.append(plus, model, rightGroup);
  card.append(status, input, actions);

  const footer = doc.createElement("div");
  footer.className = "rsi-child-composer-footer";
  const turnsEl = doc.createElement("span");
  turnsEl.className = "rsi-composer-stat";
  const tokensEl = doc.createElement("span");
  tokensEl.className = "rsi-composer-stat";
  const contextEl = doc.createElement("span");
  contextEl.className = "rsi-composer-stat rsi-child-context-stat";
  footer.append(turnsEl, tokensEl, contextEl);
  footer.hidden = true;

  form.append(card, footer);

  let turn: string | undefined;
  let picker: ReturnType<typeof createSearchableModelPicker> | undefined;
  function closePicker() {
    picker?.dispose();
    picker = undefined;
    model.setAttribute("aria-expanded", "false");
  }
  function render() {
    const busy = !!draft.sending;
    if (busy) closePicker();
    input.value = draft.text;
    input.readOnly = busy;
    const setupSnap = controller.setup.store.getSnapshot();
    modelText.textContent = draft.model
      ? modelDisplayName(setupSnap.modelDisplayNames, draft.model)
      : t("childChat.modelShort");
    model.title = draft.model ? modelRouteKey(draft.model) : t("childChat.model");
    model.disabled = busy;
    model.hidden = !setupSnap.configuredModels.length;
    submit.disabled = busy || !/\S/.test(draft.text);
    status.textContent = draft.error ?? "";
    status.hidden = !status.textContent;
  }
  function settled(ok: boolean) {
    if (!form.isConnected) return;
    render();
    if (ok) {
      status.textContent = "";
      status.hidden = true;
    }
    if (form.contains(doc.activeElement)) input.focus();
  }
  function running(id: string | undefined) {
    turn = id;
    cancel.hidden = !id;
    cancel.disabled = false;
  }
  function setStats(stats?: ChildComposerStats) {
    if (!stats || stats.turns <= 0) {
      footer.hidden = true;
      return;
    }
    footer.hidden = false;
    const turnCountText = t(stats.turns === 1 ? "stats.turn" : "stats.turns", {n: stats.turns});
    const stepCountText = stats.steps > 0 ? ` ${t(stats.steps === 1 ? "fold.oneStep" : "fold.steps", {count: stats.steps})}` : "";
    const tpsText = stats.tps && stats.tps > 0 ? ` · ${t("stats.rate", {rate: stats.tps})}` : "";
    turnsEl.replaceChildren(icon(doc, "gauge"), `${turnCountText}${stepCountText}${tpsText}`);
    tokensEl.replaceChildren(icon(doc, "tokens"), `${t("stats.tokens", {count: String(stats.tokens)})} · ${t("stats.hit", {percent: 0})}`);
    contextEl.replaceChildren(icon(doc, "activity"), "<1%");
  }
  cancel.onclick = async () => {
    if (!turn) return;
    const id = turn;
    cancel.disabled = true;
    try {
      await stop(id);
    } catch (error) {
      if (turn !== id) return;
      cancel.disabled = false;
      status.textContent = error instanceof Error ? error.message : String(error);
      status.hidden = !status.textContent;
    }
  };
  function choose(ref: ModelRefWire | null) {
    draft.model = ref;
    closePicker();
    render();
    model.focus();
  }
  model.setAttribute("aria-expanded", "false");
  model.onclick = () => {
    if (picker) return closePicker();
    const setup = controller.setup;
    const {configuredModels, latestDescription, modelDisplayNames} = setup.store.getSnapshot();
    picker = createSearchableModelPicker({
      doc, id:"rsi-child-model",
      describeCached: ref => setup.cachedDescription(modelRouteKey(ref)),
      displayNameFor: ref => modelDisplayName(setup.store.getSnapshot().modelDisplayNames, ref),
      onSelect: choose,
    });
    picker.update(configuredModels, draft.model, latestDescription, modelDisplayNames);
    if (draft.model) {
      const reset = action(t("childChat.model"));
      reset.onclick = () => choose(null);
      picker.container.append(reset);
    }
    card.insertBefore(picker.container, actions);
    model.setAttribute("aria-expanded", "true");
    picker.searchInput.focus();
    picker.reveal();
  };
  input.oninput = () => {
    edit(input.value);
    status.textContent = "";
    status.hidden = true;
    submit.disabled = !/\S/.test(input.value);
  };
  form.onkeydown = event => {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape" && picker) {
      event.preventDefault();
      event.stopPropagation();
      closePicker();
      model.focus();
    } else if (event.target === input && event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      if (!submit.disabled) form.requestSubmit();
    }
  };
  form.onsubmit = event => {
    event.preventDefault();
    if (submit.disabled || !form.isConnected) return;
    input.focus();
    void send().then(settled);
    render();
  };
  render();
  running(undefined);
  void draft.sending?.then(settled);
  return {element:form, running, setStats};
}
