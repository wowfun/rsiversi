import { t } from "../../kernel/i18n.ts";

export function showConfirmation(
  doc: Document,
  options: {
    action: string;
    title: string;
    message: string;
    items?: readonly string[];
    confirm: string;
    danger?: boolean;
  },
  onClose: (confirmed: boolean) => void,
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
  cancel.autofocus = true;
  cancel.className = "rsi-btn-ghost";
  cancel.textContent = t("common.cancel");
  const confirm = doc.createElement("button");
  confirm.value = "confirm";
  confirm.dataset.action = options.action;
  confirm.className = options.danger ? "rsi-btn rsi-btn-danger" : "rsi-btn";
  confirm.textContent = options.confirm;
  actions.append(cancel, confirm);
  if (list) dialog.append(title, message, list, actions);
  else dialog.append(title, message, actions);
  dialog.addEventListener("close", () => {
    const confirmed = dialog.returnValue === "confirm";
    dialog.remove();
    onClose(confirmed);
  }, {once:true});
  doc.body.append(dialog);
  dialog.showModal();
  return dialog;
}
