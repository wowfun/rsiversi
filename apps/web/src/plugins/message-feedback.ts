import { t } from "../kernel/i18n.ts";
import {
  feedbackCategories, type AnswerFeedback, type ConversationEntry,
  type FeedbackRating, type SavedAnswerFeedback, type WorkbenchController,
} from "../models/session-store.ts";

function acknowledge(root:HTMLElement, removed:boolean) {
  root.querySelector(".rsi-feedback-toast")?.remove();
  const notice = root.ownerDocument.createElement("div");
  notice.className = "rsi-feedback-toast";
  notice.setAttribute("role","status");
  (root.querySelector(".rsi-composer") ?? root).append(notice);
  notice.textContent = t(removed ? "feedback.retracted" : "feedback.sent");
  setTimeout(()=>notice.remove(),2800);
}

export function openFeedback(root:HTMLElement, controller:WorkbenchController, opener:HTMLElement,
  answer?:{entry:ConversationEntry; rating:FeedbackRating}) {
  const session = controller.store.getSnapshot().activeSessionId;
  const editor = answer && controller.feedbackFor(answer.entry);
  if (!session || answer && !editor) return;
  const current = () => editor ? editor.currentSession() : controller.store.getSnapshot().activeSessionId === session;
  const doc = root.ownerDocument;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-feedback";
  const form = doc.createElement("form");
  const title = doc.createElement("h2");
  title.id = "rsi-feedback-title";
  title.textContent = t(!answer ? "feedback.sessionTitle" :
    answer.rating === "positive" ? "feedback.positiveTitle" : "feedback.negativeTitle");
  dialog.setAttribute("aria-labelledby",title.id);

  const fields = doc.createElement("fieldset");
  const categories = doc.createElement("div");
  categories.setAttribute("role","group");
  categories.setAttribute("aria-label",t("feedback.reason"));
  let selected:AnswerFeedback["category"];
  let send:ReturnType<WorkbenchController["prepareSessionFeedback"]> | undefined;
  function choose(category:AnswerFeedback["category"]) {
    selected = category;
    send = undefined;
    for (const chip of categories.children) {
      chip.setAttribute("aria-pressed",String((chip as HTMLButtonElement).value === category));
    }
  }
  for (const value of feedbackCategories) {
    const chip = doc.createElement("button");
    chip.type = "button";
    chip.className = "rsi-btn-ghost";
    chip.value = value;
    chip.textContent = t(`feedback.${value}`);
    chip.setAttribute("aria-pressed","false");
    chip.onclick = () => choose(value === selected ? undefined : value);
    categories.append(chip);
  }
  const label = doc.createElement("label");
  label.textContent = t("feedback.note");
  const note = doc.createElement("textarea");
  note.rows = 3;
  note.className = "rsi-input";
  note.oninput = () => { send = undefined; };
  label.append(note);
  fields.append(categories,label);
  const status = doc.createElement("div");
  status.setAttribute("role","status");
  const bridge = controller.desktopBridge;
  if (bridge && !answer) {
    const device = doc.createElement("button");
    device.type = "button";
    device.className = "rsi-btn-ghost";
    device.textContent = t("feedback.deviceInfo");
    device.onclick = async () => {
      busy(true);
      status.textContent = "";
      try {
        const details = await bridge.invoke({kind:"device_info"});
        if (typeof details !== "string") throw new Error();
        note.value += (note.value ? "\n" : "") + details;
        send = undefined;
        device.remove();
      } catch {
        status.textContent = t("feedback.deviceError");
      } finally {
        busy(false);
        note.focus();
      }
    };
    fields.append(device);
  }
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
  footer.append(cancel,submit);
  form.append(title,fields,status,footer);
  dialog.append(form);
  root.append(dialog);

  let loaded = !answer;
  let head: SavedAnswerFeedback | null = null;
  function busy(pending:boolean) {
    fields.disabled = pending || !loaded;
    submit.disabled = pending;
    dialog.setAttribute("aria-busy",String(pending));
  }
  function done(removed = false) {
    if (!dialog.open || !current()) return;
    dialog.close();
    acknowledge(root,removed);
  }
  async function update() {
    if (submit.disabled) return;
    busy(true);
    status.textContent = "";
    try {
      if (!answer || !editor) {
        send ??= controller.prepareSessionFeedback(session!,selected,note.value);
        await send();
        done();
        return;
      }
      const {entry,rating} = answer;
      let value:AnswerFeedback | null = null;
      if (!loaded) {
        head = await editor.read();
        if (!dialog.open || !current()) return;
        loaded = true;
        submit.textContent = t("feedback.submit");
        if (head?.value.rating !== rating) return;
        choose(head.value.category);
        note.value = head.value.note ?? "";
        if (entry.rating !== rating || entry.feedbackVersion !== head.version) return;
      } else {
        value = {rating,...(selected && {category:selected}),...(note.value.trim() && {note:note.value})};
      }
      const result = await editor.change(head,value);
      if (!dialog.open || !result) return;
      head = result.current;
      if (result.status === "saved") done(!value);
      else {
        const key = head ? (head.value.rating === "positive" ? "feedback.helpful" : "feedback.unhelpful") : "feedback.unrated";
        status.textContent = t("feedback.conflict",{rating:t(key)});
      }
    } catch (error) {
      status.textContent = error instanceof Error ? error.message : String(error);
      if (!loaded) submit.textContent = t("feedback.retry");
    } finally {
      busy(false);
    }
  }
  form.onsubmit = event => { event.preventDefault(); void update(); };
  const unsubscribe = controller.store.subscribe(() => {
    if (!current() && dialog.open) dialog.close();
  });
  dialog.addEventListener("close",()=>{
    unsubscribe();
    dialog.remove();
    if (!current()) return;
    if (!answer) opener.focus({preventScroll:true});
    else {
      const glyph = answer.rating === "positive" ? "thumb-up" : "thumb-down";
      opener.querySelector<HTMLElement>(`[data-message-action="${glyph}"]`)?.focus();
    }
  },{once:true});
  dialog.showModal();
  if (answer) void update();
}
