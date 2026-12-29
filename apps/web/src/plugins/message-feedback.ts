import { t } from "../kernel/i18n.ts";
import { icon } from "../primitives/icon.ts";
import {
  feedbackCategories, type AnswerFeedback, type SessionViewController,
  type FeedbackRating, type WorkbenchController,
} from "../models/session-store.ts";

function acknowledge(root:HTMLElement, message:string) {
  const host = root.querySelector(".rsi-composer, .rsi-child-composer") ?? root;
  host.querySelector(".rsi-feedback-toast")?.remove();
  const notice = root.ownerDocument.createElement("div");
  notice.className = "rsi-feedback-toast";
  notice.setAttribute("role","status");
  host.append(notice);
  notice.textContent = message;
  setTimeout(()=>notice.remove(),2800);
}

type FeedbackEditor = NonNullable<ReturnType<SessionViewController["feedbackFor"]>>;
type FeedbackHead = ReturnType<FeedbackEditor["current"]>;

function ratingLabel(head:FeedbackHead) {
  return t(!head ? "feedback.unrated" : head.rating === "positive" ? "feedback.helpful" : "feedback.unhelpful");
}

export function messageFeedbackActions(
  root:HTMLElement, controller:WorkbenchController, editor:FeedbackEditor,
) {
  let reading: Promise<void> | undefined;
  let busy = false;
  const buttons = (["positive","negative"] as const).map(rating => {
    const positive = rating === "positive";
    const button = root.ownerDocument.createElement("button");
    button.type = "button";
    button.className = "rsi-message-action";
    const glyph = positive ? "thumb-up" : "thumb-down";
    button.dataset.messageAction = glyph;
    button.setAttribute("aria-label",t(positive ? "feedback.helpful" : "feedback.unhelpful"));
    button.append(icon(root.ownerDocument, glyph));
    button.onclick = () => void choose(rating,button);
    button.addEventListener("pointerenter", seed);
    button.addEventListener("focus", seed);
    return button;
  });
  function paint() {
    const head = editor.current();
    for (const [i,button] of buttons.entries()) {
      const active = head?.rating === (i === 0 ? "positive" : "negative");
      button.setAttribute("aria-pressed", String(active));
      button.title = active ? t(i === 0 ? "feedback.removeHelpful" : "feedback.removeUnhelpful")
        : button.getAttribute("aria-label")!;
    }
  }
  function ensure() {
    if (editor.current() === undefined) {
      reading ??= editor.read().then(paint).finally(() => { reading = undefined; });
    }
    return reading;
  }
  function seed() {
    // A failed hover read can be retried by the next explicit activation.
    void ensure()?.catch(() => {});
  }
  async function choose(rating:FeedbackRating, button:HTMLButtonElement) {
    if (busy || editor.signal.aborted) return;
    busy = true;
    button.setAttribute("aria-busy","true");
    const current = () => button.isConnected && !editor.signal.aborted;
    try {
      const pending = ensure();
      if (pending) await pending;
      if (!current()) return;
      const head = editor.current();
      if (head?.rating !== rating) {
        if (pending && (button.closest("[inert]") || !button.checkVisibility() ||
            button.ownerDocument.querySelector("dialog:modal"))) return;
        openFeedback(root,controller,button,{editor,paint,rating});
        return;
      }
      const result = await editor.change(head,null);
      if (!result || !current()) return;
      paint();
      acknowledge(root,result.status === "saved" ? t("feedback.retracted")
        : t("feedback.changed",{rating:ratingLabel(result.current)}));
    } catch {
      if (current()) acknowledge(root,t(editor.current() === undefined ? "feedback.readError" : "feedback.unconfirmed"));
    } finally {
      busy = false;
      button.removeAttribute("aria-busy");
    }
  }
  paint();
  return buttons;
}

export function openFeedback(root:HTMLElement, controller:WorkbenchController, opener:HTMLElement,
  answer?:{editor:FeedbackEditor; paint:()=>void; rating:FeedbackRating}) {
  const view = controller.primaryView;
  const source = answer?.editor ?? view;
  if (!source || source.signal.aborted) return;
  const {signal} = source;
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

  function busy(pending:boolean) {
    fields.disabled = pending;
    submit.disabled = pending;
    dialog.setAttribute("aria-busy",String(pending));
  }
  function done() {
    if (!dialog.open || signal.aborted) return;
    dialog.close();
    acknowledge(root,t("feedback.sent"));
  }
  async function update() {
    if (submit.disabled) return;
    busy(true);
    status.textContent = "";
    try {
      if (!answer) {
        send ??= controller.prepareSessionFeedback(view!.targetSessionId,selected,note.value);
        await send();
        done();
        return;
      }
      const {editor,rating} = answer;
      const result = await editor.change(editor.current() ?? null,
        {rating,...(selected && {category:selected}),...(note.value.trim() && {note:note.value})});
      if (!dialog.open || !result || signal.aborted) return;
      answer.paint();
      if (result.status === "saved") done();
      else status.textContent = t("feedback.conflict",{rating:ratingLabel(result.current)});
    } catch (error) {
      status.textContent = error instanceof Error ? error.message : String(error);
    } finally {
      busy(false);
    }
  }
  form.onsubmit = event => { event.preventDefault(); void update(); };
  const close = () => dialog.close();
  signal.addEventListener("abort", close);
  dialog.addEventListener("close",()=>{
    signal.removeEventListener("abort", close);
    dialog.remove();
    if (signal.aborted) return;
    opener.focus({preventScroll:true});
  },{once:true});
  dialog.showModal();
}
