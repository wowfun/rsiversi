import type { SlotAuthorityHandle } from "../../kernel/slots.ts";
import { modelDisplayName, type ModelRefWire, type SetupController } from "../../models/setup-store.ts";
import { t } from "../../kernel/i18n.ts";

export function showConfirmation(
  doc: Document,
  options: {
    action: string;
    title: string;
    message: string;
    items?: readonly string[];
    confirm: string;
    cancel?: string;
    acknowledge?: string;
    danger?: boolean;
    remember?: string;
    content?: (dialog: HTMLDialogElement) => () => void;
  },
  onClose: (confirmed: boolean, remember: boolean) => void,
) {
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-risk-dialog";
  const title = doc.createElement("h2");
  title.id = `rsi-${options.action}-title`;
  title.textContent = options.title;
  const message = doc.createElement("p");
  message.id = `rsi-${options.action}-message`;
  message.textContent = options.message;
  dialog.setAttribute("aria-labelledby", title.id);
  dialog.setAttribute("aria-describedby", message.id);

  let list: HTMLUListElement | undefined;
  if (options.items?.length) {
    list = doc.createElement("ul");
    list.className = "rsi-risk-list";
    for (const item of options.items) {
      const li = doc.createElement("li");
      li.textContent = item;
      list.append(li);
    }
  }

  const actions = doc.createElement("form");
  actions.method = "dialog";
  const cancel = doc.createElement("button");
  cancel.value = "cancel";
  cancel.autofocus = !options.acknowledge;
  cancel.className = "rsi-btn-ghost";
  cancel.textContent = options.cancel ?? t("common.cancel");
  const confirm = doc.createElement("button");
  confirm.value = "confirm";
  confirm.dataset.action = options.action;
  confirm.className = options.danger ? "rsi-btn rsi-btn-danger" : "rsi-btn";
  confirm.textContent = options.confirm;
  actions.append(cancel, confirm);
  dialog.append(title, message);
  if (list) dialog.append(list);
  const cleanup = options.content?.(dialog);
  let acknowledgement: HTMLInputElement | undefined;
  if (options.acknowledge) {
    const label = doc.createElement("label");
    label.className = "rsi-risk-acknowledgement";
    const check = doc.createElement("input");
    check.type = "checkbox";
    check.autofocus = true;
    confirm.disabled = true;
    check.addEventListener("change", () => { confirm.disabled = !check.checked; });
    const description = doc.createElement("span");
    description.textContent = options.acknowledge;
    label.append(check, description);
    dialog.append(label);
    acknowledgement = check;
  }
  let remember: HTMLInputElement | undefined;
  if (options.remember) {
    const label = doc.createElement("label");
    label.className = "rsi-risk-acknowledgement rsi-risk-remember";
    remember = doc.createElement("input");
    remember.type = "checkbox";
    remember.name = "skip_confirmation";
    label.append(remember, options.remember);
    dialog.append(label);
  }
  dialog.append(actions);
  dialog.addEventListener("close", () => {
    const confirmed = dialog.returnValue === "confirm" && (!acknowledgement || acknowledgement.checked);
    cleanup?.();
    dialog.remove();
    onClose(confirmed, confirmed && remember?.checked === true);
  }, {once:true});
  doc.body.append(dialog);
  dialog.showModal();
  return dialog;
}

type Scope = "session" | "default";
type Risk = "auto" | "danger-full-access";

export type PermissionConfirmationHost = ReturnType<typeof createPermissionConfirmationHost>;

export function createPermissionConfirmationHost(
  doc: Document,
  setup: SetupController,
  openSettings: () => void,
  slot?: SlotAuthorityHandle,
) {
  let active: HTMLDialogElement | undefined;

  function cancel(dialog: HTMLDialogElement | undefined) {
    if (dialog && active === dialog) {
      active = undefined;
      dialog.close();
    }
  }

  function ask(preset: Risk, scope: Scope, reviewer: ModelRefWire | null | undefined, save: (remember:boolean) => void) {
    cancel(active);
    if (setup.store.getSnapshot().skipConfirmations.includes(preset)) {
      save(false);
      return;
    }
    const auto = preset === "auto";
    const future = scope === "default";
    const dialog = showConfirmation(doc, {
      action:auto ? "confirm-auto-review" : "confirm-full-access",
      title:auto ? t(future ? "settings.permission.autoTitle" : "composer.permission.autoTitle")
        : t(future ? "settings.permission.riskTitle" : "composer.permission.riskTitle"),
      message:auto ? t("composer.permission.autoBody") :
        t(future ? "settings.permission.riskBody" : "composer.permission.riskBody"),
      confirm:t(auto ? "composer.permission.autoEnable" : "composer.permission.riskConfirm"),
      acknowledge:t(auto ? "composer.permission.autoAcknowledge" : "composer.permission.riskAcknowledge"),
      remember:t("composer.permission.remember"),
      danger:!auto,
      content:host => {
        const stop = auto && autoContent(host, reviewer);
        const stopReview = auto && setup.autoReview.subscribe(() => {
          if (!setup.autoReview.getSnapshot()?.value.enabled) cancel(host);
        });
        const outlet = slot?.mountOutlet(doc.createElement("section"), {entryKey:preset, props:{preset,scope}});
        if (outlet) host.append(outlet.element);
        return () => {
          if (stopReview) stopReview();
          if (stop) stop.abort();
          outlet?.dispose();
        };
      },
    }, (confirmed, remember) => {
      if (active !== dialog) return;
      active = undefined;
      if (confirmed) save(remember);
    });
    active = dialog;
    return dialog;
  }

  function autoContent(dialog: HTMLDialogElement, reviewer: ModelRefWire | null | undefined) {
    const row = doc.createElement("div");
    row.className = "rsi-review-model";
    const label = doc.createElement("div");
    const name = doc.createElement("strong");
    label.append(t("composer.permission.reviewModel"), name);
    const open = doc.createElement("button");
    open.className = "rsi-btn-ghost";
    open.type = "button";
    open.textContent = t("composer.permission.openSettings");
    open.onclick = () => {
      cancel(dialog);
      openSettings();
    };
    row.append(label, open);
    const cost = doc.createElement("p");
    cost.textContent = t("composer.permission.reviewCost");
    dialog.append(row, cost);
    const show = (model?: ModelRefWire | null) => {
      name.textContent = model ? modelDisplayName(setup.store.getSnapshot().modelDisplayNames,model)
        : t("composer.permission.reviewUnavailable");
    };
    if (reviewer !== null) return show(reviewer);
    const read = new AbortController();
    name.textContent = t("workspace.loading");
    void setup.defaultReviewer(read.signal).then(show, () => show());
    return read;
  }

  return {cancel, ask};
}
