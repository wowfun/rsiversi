import { t } from "../kernel/i18n.ts";
import {
  feedbackCategories, type AnswerFeedback, type ConversationEntry,
  type FeedbackRating, type SavedAnswerFeedback, type WorkbenchController,
} from "../models/session-store.ts";

export function openMessageFeedback(root: HTMLElement, controller: WorkbenchController,
  article: HTMLElement, entry: ConversationEntry, rating: FeedbackRating) {
  const editor = controller.feedbackFor(entry);
  if (!editor) return;
  const doc = root.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-feedback";
  const form = doc.createElement("form");
  const title = doc.createElement("h2");
  title.id = "rsi-feedback-title";
  title.textContent = t(rating === "positive" ? "feedback.positiveTitle" : "feedback.negativeTitle");
  dialog.setAttribute("aria-labelledby", title.id);
  const fields = doc.createElement("fieldset");
  const categoryLabel = doc.createElement("label");
  categoryLabel.textContent = t("feedback.reason");
  const category = doc.createElement("select");
  category.className = "rsi-select";
  for (const value of ["", ...feedbackCategories]) {
    const option = doc.createElement("option");
    option.value = value;
    option.textContent = t(value ? `feedback.${value}` : "feedback.noCategory");
    category.append(option);
  }
  categoryLabel.append(category);
  const noteLabel = doc.createElement("label");
  noteLabel.textContent = t("feedback.note");
  const note = doc.createElement("textarea");
  note.rows = 3;
  note.className = "rsi-input";
  noteLabel.append(note);
  fields.append(categoryLabel, noteLabel);
  const status = doc.createElement("div");
  status.setAttribute("role", "status");
  const footer = doc.createElement("footer");
  const cancel = doc.createElement("button");
  cancel.type = "button";
  cancel.className = "rsi-btn";
  cancel.textContent = t("settings.cancel");
  cancel.onclick = () => dialog.close();
  const submit = doc.createElement("button");
  submit.type = "submit";
  submit.className = "rsi-btn";
  submit.textContent = t("feedback.submit");
  footer.append(cancel, submit);
  form.append(title, fields, status, footer);
  dialog.append(form);
  root.append(dialog);

  let loaded = false;
  let head: SavedAnswerFeedback | null = null;
  const busy = (pending: boolean) => {
    fields.disabled = pending || !loaded;
    submit.disabled = pending;
    dialog.setAttribute("aria-busy", String(pending));
  };
  const save = async (value: AnswerFeedback | null) => {
    const result = await editor.change(head, value);
    if (!dialog.open || !result) return;
    head = result.current;
    if (result.status === "saved") dialog.close();
    else {
      const label = head ? (head.value.rating === "positive" ? "feedback.helpful" : "feedback.unhelpful") : "feedback.unrated";
      status.textContent = t("feedback.conflict", { rating: t(label) });
    }
  };
  const update = async () => {
    busy(true);
    status.textContent = "";
    try {
      if (!loaded) {
        head = await editor.read();
        if (!dialog.open || !editor.currentSession()) return;
        loaded = true;
        submit.textContent = t("feedback.submit");
        if (head?.value.rating === rating) {
          category.value = head.value.category ?? "";
          note.value = head.value.note ?? "";
          if (entry.rating === rating && entry.feedbackVersion === head.version) {
            await save(null);
          }
        }
      } else {
        const reason = feedbackCategories.find(value => value === category.value);
        await save({ rating, ...(reason && { category: reason }),
          ...(note.value.trim() && { note: note.value }) });
      }
    } catch (error) {
      status.textContent = String(error instanceof Error ? error.message : error);
      if (!loaded) submit.textContent = t("feedback.retry");
    } finally {
      busy(false);
    }
  };
  form.onsubmit = event => { event.preventDefault(); void update(); };
  const unsubscribe = controller.store.subscribe(() => {
    if (!editor.currentSession() && dialog.open) dialog.close();
  });
  dialog.addEventListener("close", () => {
    unsubscribe();
    dialog.remove();
    const glyph = rating === "positive" ? "thumb-up" : "thumb-down";
    if (editor.currentSession()) article.querySelector<HTMLElement>(`[data-message-action="${glyph}"]`)?.focus();
  }, { once: true });
  dialog.showModal();
  void update();
}
