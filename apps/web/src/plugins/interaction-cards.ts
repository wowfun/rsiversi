import { reviewChoiceLabel, sandboxLabels, t } from "../kernel/i18n.ts";
import type { PendingApprovalItem, PendingQuestionItem, WorkbenchController } from "../models/session-store.ts";

async function sendDecision(card: HTMLElement, controls: HTMLFieldSetElement, send: () => Promise<boolean>) {
  if (controls.disabled) return;
  const doc = card.ownerDocument;
  const focused = doc.activeElement;
  controls.disabled = true;
  card.setAttribute("aria-busy", "true");
  if (!await send() && card.isConnected) {
    controls.disabled = false;
    card.removeAttribute("aria-busy");
    if (doc.activeElement === doc.body && focused instanceof HTMLElement && controls.contains(focused)) focused.focus();
  }
}

function approvalCard(doc: Document, controller: WorkbenchController, approval: PendingApprovalItem, tool?: string) {
  const card = doc.createElement("div");
  card.className = "rsi-interaction-card";
  card.dataset.approvalId = approval.id;
  const title = doc.createElement("strong");
  const reason = doc.createElement("p");
  card.append(title, reason);
  if (approval.review) {
    const review = approval.review;
    const details = doc.createElement("dl");
    details.className = "rsi-approval-details rsi-review-document";
    details.tabIndex = 0;
    const row = (label: string) => {
      const term = doc.createElement("dt");
      term.dataset.label = label;
      const value = doc.createElement("dd");
      details.append(term, value);
      return value;
    };
    if (review.execution) {
      const location = review.execution.binding.location;
      const value = row("approval.location");
      if (location.kind === "local") value.dataset.label = "approval.local";
      else value.textContent = `SSH · ${location.target}`;
      if (review.execution.workspace !== review.cwd) row("approval.workspace").textContent = review.execution.workspace;
    }
    row("approval.cwd").textContent = review.cwd;
    row("approval.sandbox").dataset.label = sandboxLabels[review.sandbox];
    const code = (label: string, text: string) => {
      const pre = doc.createElement("pre");
      pre.textContent = text;
      row(label).append(pre);
    };
    const args = review.arguments;
    if ((tool === "bash" || tool === "pwsh") && args && typeof args === "object" &&
        "command" in args && typeof args.command === "string" && args.command) {
      const {command, ...options} = args;
      code("approval.command", command);
      if (Object.keys(options).length) code("approval.arguments", JSON.stringify(options, null, 2));
    } else {
      code("approval.arguments", JSON.stringify(args, null, 2));
    }
    card.append(details);
  }
  const bar = doc.createElement("fieldset");
  bar.className = "rsi-approval-actions rsi-composer-group";
  for (const allow of [true, false]) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = allow ? "rsi-btn rsi-btn-primary" : "rsi-btn rsi-btn-danger";
    button.dataset.action = allow ? "approve-tool" : "deny-tool";
    button.dataset.label = allow ? "approval.approve" : "approval.deny";
    button.addEventListener("click", () => sendDecision(card, bar, () => controller.answerApproval(approval, allow)));
    bar.append(button);
  }
  card.append(bar);
  return card;
}

function questionCard(doc: Document, controller: WorkbenchController, question: PendingQuestionItem) {
  const form = doc.createElement("form");
  form.className = "rsi-interaction-card";
  form.dataset.questionId = question.id;
  const controls = doc.createElement("fieldset");
  controls.className = "rsi-review-controls";
  form.append(doc.createElement("strong"), controls);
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
      const showChoice = () => {
        for (const button of options.children) {
          const pressed = String(button.textContent === input.value);
          if (button.ariaPressed !== pressed) button.ariaPressed = pressed;
        }
      };
      input.addEventListener("input", showChoice);
      for (const text of item.options) {
        const button = doc.createElement("button");
        button.type = "button";
        button.className = "rsi-btn";
        button.textContent = text;
        button.ariaPressed = "false";
        button.addEventListener("click", () => {
          input.value = text;
          showChoice();
        });
        options.append(button);
      }
      field.append(options);
    }
    field.append(input);
    controls.append(field);
    return input;
  });
  const submit = doc.createElement("button");
  submit.type = "submit";
  submit.className = "rsi-btn rsi-btn-primary";
  controls.append(submit);
  form.addEventListener("submit", event => {
    event.preventDefault();
    void sendDecision(form, controls, () => controller.answerQuestion(question.id, {
      answers: inputs.map(input => input.value),
    }));
  });
  return form;
}

function reviewCard(doc: Document, controller: WorkbenchController, question: PendingQuestionItem,
  review: NonNullable<PendingQuestionItem["review"]>) {
  const card = doc.createElement("section");
  card.className = "rsi-interaction-card";
  card.dataset.questionId = question.id;
  card.dataset.reviewBinding = review.binding;
  const heading = doc.createElement("strong");
  const documentText = doc.createElement("div");
  documentText.className = "rsi-review-document";
  documentText.textContent = question.questions[0]!.prompt;
  documentText.tabIndex = 0;
  const controls = doc.createElement("fieldset");
  controls.className = "rsi-review-controls";
  const label = doc.createElement("label");
  const feedback = doc.createElement("textarea");
  feedback.className = "rsi-input";
  feedback.rows = 2;
  feedback.maxLength = 4096;
  label.append(doc.createElement("span"), feedback);
  const choices = doc.createElement("div");
  choices.className = "rsi-composer-group";
  for (const choice of review.choices) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn";
    button.addEventListener("click", () => sendDecision(card, controls, () =>
      controller.answerQuestion(question.id, {
        answers: [], review: {binding:review.binding, choice_id:choice.id, feedback:feedback.value.trim() ? feedback.value : null},
      })));
    choices.append(button);
  }
  controls.append(label, choices);
  card.append(heading, documentText, controls);
  return card;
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
      const key = `a/${approval.subject.session_id}/${approval.id}/${approval.review?.request_sha256 ?? ""}`;
      const existing = previous.get(key);
      const tool = /^run tool ([A-Za-z0-9][\w.-]*)$/.exec(approval.action)?.[1];
      const el = existing ?? approvalCard(doc, controller, approval, tool);
      const title = tool ? t("approval.runTool", {tool}) : approval.action;
      if (el.firstChild!.textContent !== title) {
        el.firstChild!.textContent = title;
        el.querySelector("fieldset")!.setAttribute("aria-label", title);
      }
      const reason = el.children[1]!;
      const explanation = approval.reason === "Required by the execution policy" ? t("approval.executionPolicy") : approval.reason;
      if (reason.textContent !== explanation) reason.textContent = explanation;
      if (!existing || localeChanged) {
        for (const label of el.querySelectorAll<HTMLElement>("[data-label]")) label.textContent = t(label.dataset.label!);
      }
      next.set(key, el);
    }
    for (const question of questions) {
      const key = `q/${question.turn_id}/${question.id}`;
      const previousCard = previous.get(key);
      const existing = previousCard?.dataset.reviewBinding === question.review?.binding ? previousCard : undefined;
      const el = existing ?? (question.review
        ? reviewCard(doc, controller, question, question.review) : questionCard(doc, controller, question));
      if (!existing || localeChanged) {
        el.firstChild!.textContent = t(question.review ? "question.review" : "question.title");
        if (question.review) {
          el.querySelector("label span")!.textContent = t("question.feedback");
          const buttons = el.querySelectorAll("button");
          question.review.choices.forEach((choice, index) => { buttons[index]!.textContent = reviewChoiceLabel(choice); });
        } else {
          el.querySelector('button[type="submit"]')!.textContent = t("question.submit");
          for (const input of el.querySelectorAll("input")) input.placeholder = t("question.placeholder");
        }
      }
      next.set(key, el);
    }
    for (const [key, el] of previous) if (next.get(key) !== el) el.remove();
    let cursor = zone.firstElementChild;
    for (const el of next.values()) {
      if (el === cursor) cursor = cursor.nextElementSibling;
      else zone.insertBefore(el, cursor);
    }
    previous = next;
  };
}
