import { t } from "../kernel/i18n.ts";
import type { RenameTarget } from "../models/navigation.ts";
import type { WorkbenchController } from "../models/session-store.ts";

export function openRenameSession(root: HTMLElement, controller: WorkbenchController, session: string,
  isCompositionKey: (event: KeyboardEvent) => boolean) {
  const doc = root.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-modal-form rsi-rename-session";
  const heading = doc.createElement("h2");
  heading.id = "rsi-rename-heading";
  heading.textContent = t("rename.title");
  dialog.setAttribute("aria-labelledby", heading.id);
  const input = doc.createElement("input");
  input.setAttribute("aria-label", t("rename.name"));
  const notice = doc.createElement("p");
  notice.setAttribute("role", "alert");
  const actions = doc.createElement("div");
  const reload = doc.createElement("button");
  reload.className = "rsi-btn";
  reload.textContent = t("rename.reload");
  reload.hidden = true;
  const cancel = doc.createElement("button");
  cancel.className = "rsi-btn";
  cancel.textContent = t("settings.cancel");
  cancel.onclick = () => dialog.close();
  const save = doc.createElement("button");
  save.className = "rsi-btn rsi-btn-primary";
  save.textContent = t("rename.save");
  const read = new AbortController();
  let target: RenameTarget | undefined;
  let saving = false;

  function update() {
    save.disabled = saving || !target || !input.value.trim();
    cancel.disabled = saving;
    input.readOnly = saving || !target;
  }
  function failed(error: unknown) {
    target = undefined;
    notice.textContent = error instanceof Error ? error.message : String(error);
    reload.hidden = false;
    update();
  }
  async function load(fresh: boolean) {
    reload.hidden = true;
    try {
      const current = await controller.renameTarget(session, read.signal, fresh);
      if (!dialog.open) return;
      target = current;
      input.value = target.metadata.title ?? "";
      notice.textContent = "";
      update();
      input.focus();
      input.select();
    } catch (error) {
      if (dialog.open) failed(error);
    }
  }
  save.onclick = async () => {
    if (save.disabled || !target) return;
    const title = input.value.trim();
    if (title === target.metadata.title) { dialog.close(); return; }
    if (title.length > 256 || new TextEncoder().encode(title).length > 256 || /\p{Cc}/u.test(title)) {
      notice.textContent = t("rename.invalid");
      input.focus();
      return;
    }
    saving = true;
    update();
    try {
      await controller.renameSession(target, title);
      dialog.close();
    } catch (error) {
      saving = false;
      failed(error);
      reload.focus();
    }
  };
  input.oninput = () => { notice.textContent = ""; update(); };
  input.onkeydown = event => {
    if (event.key === "Enter" && !isCompositionKey(event)) { event.preventDefault(); save.click(); }
  };
  reload.onclick = () => void load(true);
  dialog.addEventListener("cancel", event => { if (saving) event.preventDefault(); });
  dialog.addEventListener("close", () => { read.abort(); dialog.remove(); }, {once: true});
  actions.append(reload, cancel, save);
  dialog.append(heading, input, notice, actions);
  root.append(dialog);
  update();
  dialog.showModal();
  void load(false);
}
