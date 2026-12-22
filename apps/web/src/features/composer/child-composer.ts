import { icon } from "../../primitives/icon.ts";
import { t } from "../../kernel/i18n.ts";
import type { WorkbenchController } from "../../models/session-store.ts";
import { modelDisplayName, modelRouteKey, type ModelRefWire } from "../../models/setup-store.ts";
import { createSearchableModelPicker } from "./model-selection.ts";

export function createChildComposer(doc: Document, controller: WorkbenchController, target: string) {
  const {draft, edit, send, stop} = controller.childReply(target);
  const form = doc.createElement("form");
  form.className = "rsi-child-composer";
  const input = doc.createElement("textarea");
  input.placeholder = t("childChat.prompt");
  input.setAttribute("aria-label", input.placeholder);
  input.rows = 2;
  const status = doc.createElement("p");
  status.setAttribute("role", "status");

  function action(label: string) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn-ghost";
    button.textContent = label;
    return button;
  }
  const model = action("");
  const cancel = action(t("composer.cancel"));
  const submit = action("");
  submit.title = t("composer.send");
  submit.setAttribute("aria-label", submit.title);
  submit.append(icon(doc,"arrow-up"));
  submit.type = "submit";
  submit.className = "rsi-composer-icon rsi-send";
  const actions = doc.createElement("div");
  actions.append(model, cancel, submit);
  form.append(status, input, actions);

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
    model.textContent = draft.model ? modelDisplayName(setupSnap.modelDisplayNames, draft.model) : t("childChat.model");
    model.title = draft.model ? modelRouteKey(draft.model) : t("composer.model.label");
    model.disabled = busy;
    model.hidden = !setupSnap.configuredModels.length;
    submit.disabled = busy || !/\S/.test(draft.text);
    status.textContent = draft.error ?? "";
  }
  function settled(ok: boolean) {
    if (!form.isConnected) return;
    render();
    if (ok) status.textContent = t("childChat.sent");
    if (form.contains(doc.activeElement)) input.focus();
  }
  function running(id: string | undefined) {
    turn = id;
    cancel.hidden = !id;
    cancel.disabled = false;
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
    form.insertBefore(picker.container, actions);
    model.setAttribute("aria-expanded", "true");
    picker.searchInput.focus();
    picker.reveal();
  };
  input.oninput = () => {
    edit(input.value);
    status.textContent = "";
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
  return {element:form, running};
}
