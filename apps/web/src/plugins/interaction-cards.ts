import { t } from "../kernel/i18n.ts";
import type { PendingApprovalItem, PendingQuestionItem, WorkbenchController } from "../models/session-store.ts";

function approvalCard(doc: Document, controller: WorkbenchController, approval: PendingApprovalItem) {
  const card = doc.createElement("div");
  card.className = "rsi-interaction-card";
  card.dataset.approvalId = approval.id;
  const title = doc.createElement("strong");
  const reason = doc.createElement("p");
  const bar = doc.createElement("div");
  bar.className = "rsi-composer-group";
  for (const allow of [true, false]) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = allow ? "rsi-btn rsi-btn-primary" : "rsi-btn rsi-btn-danger";
    button.dataset.action = allow ? "approve-tool" : "deny-tool";
    button.addEventListener("click", () => void controller.answerApproval(approval, allow));
    bar.append(button);
  }
  card.append(title, reason, bar);
  return card;
}

function questionCard(doc: Document, controller: WorkbenchController, question: PendingQuestionItem) {
  const form = doc.createElement("form");
  form.className = "rsi-interaction-card";
  form.dataset.questionId = question.id;
  form.append(doc.createElement("strong"));
  const inputs = question.questions.map(item => {
    const field = doc.createElement("div");
    field.className = "rsi-field";
    const prompt = doc.createElement("p");
    prompt.textContent = item.prompt;
    field.append(prompt);
    const input = doc.createElement("input");
    input.type = "text";
    input.className = "rsi-input";
    input.setAttribute("aria-label", item.prompt);
    if (item.options.length) {
      const options = doc.createElement("div");
      options.className = "rsi-composer-group";
      for (const text of item.options) {
        const button = doc.createElement("button");
        button.type = "button";
        button.className = "rsi-btn";
        button.textContent = text;
        button.addEventListener("click", () => { input.value = text; });
        options.append(button);
      }
      field.append(options);
    }
    field.append(input);
    form.append(field);
    return input;
  });
  const submit = doc.createElement("button");
  submit.type = "submit";
  submit.className = "rsi-btn rsi-btn-primary";
  form.append(submit);
  form.addEventListener("submit", event => {
    event.preventDefault();
    void controller.answerQuestion(question.id, inputs.map(input => input.value));
  });
  return form;
}

export function createInteractionCards(zone: HTMLElement, controller: WorkbenchController) {
  const doc = zone.ownerDocument;
  let previous = new Map<string, HTMLElement>();
  return (localeChanged = false) => {
    const { approvals, questions } = controller.store.getSnapshot();
    zone.hidden = !approvals.length && !questions.length;
    if (zone.hidden) {
      if (previous.size) {
        zone.replaceChildren();
        previous.clear();
      }
      return;
    }
    const next = new Map<string, HTMLElement>();
    for (const approval of approvals) {
      const key = `a/${approval.subject.session_id}/${approval.id}`;
      const existing = previous.get(key);
      const el = existing ?? approvalCard(doc, controller, approval);
      const title = `${t("approval.title")}: ${approval.action}`;
      if (el.firstChild!.textContent !== title) el.firstChild!.textContent = title;
      const reason = el.children[1]!;
      if (reason.textContent !== approval.reason) reason.textContent = approval.reason;
      if (!existing || localeChanged) {
        el.querySelector('[data-action="approve-tool"]')!.textContent = t("approval.approve");
        el.querySelector('[data-action="deny-tool"]')!.textContent = t("approval.deny");
      }
      next.set(key, el);
    }
    for (const question of questions) {
      const key = `q/${question.turn_id}/${question.id}`;
      const existing = previous.get(key);
      const el = existing ?? questionCard(doc, controller, question);
      if (!existing || localeChanged) {
        el.firstChild!.textContent = t("question.title");
        el.querySelector('button[type="submit"]')!.textContent = t("question.submit");
        for (const input of el.querySelectorAll("input")) input.placeholder = t("question.placeholder");
      }
      next.set(key, el);
    }
    for (const [key, el] of previous) if (!next.has(key)) el.remove();
    let cursor = zone.firstElementChild;
    for (const el of next.values()) {
      if (el === cursor) cursor = cursor.nextElementSibling;
      else zone.insertBefore(el, cursor);
    }
    previous = next;
  };
}
