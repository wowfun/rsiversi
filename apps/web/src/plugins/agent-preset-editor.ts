import { t } from "../kernel/i18n.ts";
import type { presetDialog } from "./agent-preset-reader.ts";
import { MuxCallError } from "../kernel/mux-client.ts";
import type { AgentPresetDraft, PresetWrite, SetupController } from "../models/setup-store.ts";

type PresetSource = Awaited<ReturnType<SetupController["readPresetDocument"]>>;

export function editFailure(error: unknown) {
  if (error instanceof MuxCallError) {
    if (error.kind === "outcome_unknown") return t("preset.uncertain");
    const detail = error.detail as {code?: string; reason?: string} | null;
    switch (detail?.code) {
      case "conflict": return t("preset.stale");
      case "not_found": return t("preset.missing");
      case "exists": return t("preset.exists");
      case "read_only": return t("preset.readOnly");
      case "cannot_copy": return t("preset.cannotCopy");
      case "invalid": return [t("preset.invalid"), detail.reason].filter(Boolean).join(" ");
      case "broken": return detail.reason || t("preset.readError");
    }
  }
  return error instanceof Error ? error.message : t("preset.readError");
}

export function openPresetEditor(
  { doc, dialog, title, close, name }: ReturnType<typeof presetDialog>,
  setup: SetupController, initial: PresetSource,
  onChange: (action: PresetWrite["action"] | "refresh", target: string, notice?: string) => void,
  systemPreset = false,
) {
  const { id } = initial;
  const request = new AbortController();
  const modes = doc.createElement("div");
  modes.className = "rsi-preset-modes";
  const body = doc.createElement("div");
  body.className = "rsi-preset-body";
  const status = doc.createElement("p");
  status.setAttribute("role", "status");
  const actions = doc.createElement("footer");
  const prompt = doc.createElement("div");
  prompt.className = "rsi-preset-prompt";
  let dirty = false;
  let busy: "write" | "form" | undefined;
  let dismissPrompt: (() => void) | undefined;

  const active = (control: HTMLElement) => dialog.open && control.isConnected;

  function button(text: string, click: (() => void) | null, style = "") {
    const element = doc.createElement("button");
    element.type = "button";
    element.textContent = text;
    element.className = "rsi-btn " + style;
    if (click) element.onclick = () => { if (active(element)) click(); };
    return element;
  }

  function message(text = "") {
    status.hidden = !text;
    status.textContent = text;
  }

  function confirm(question: string, label: string, accept: () => void) {
    const focused = doc.activeElement as HTMLElement;
    const caption = doc.createElement("p");
    caption.textContent = question;
    const cancel = button(t("common.cancel"), () => dismissPrompt?.());
    dismissPrompt = () => {
      dismissPrompt = undefined;
      prompt.replaceChildren();
      actions.hidden = false;
      body.inert = modes.inert = Boolean(busy);
      focused.focus();
    };
    actions.hidden = body.inert = modes.inert = true;
    prompt.replaceChildren(caption, cancel, button(label, () => {
      dismissPrompt?.();
      accept();
    }, "rsi-btn-danger"));
    cancel.focus();
  }

  function leave() {
    if (dismissPrompt) dismissPrompt();
    else if (busy === "write") confirm(t("preset.leavePending"), t("settings.close"), () => {
      dialog.close();
      onChange("refresh", id);
    });
    else if (dirty) confirm(t("preset.discardPrompt"), t("preset.discard"), () => dialog.close());
    else dialog.close();
  }

  close.onclick = leave;
  dialog.append(modes, body, status, prompt, actions);
  dialog.onkeydown = event => {
    if (event.key !== "Escape" || event.isComposing || event.keyCode === 229) return;
    event.preventDefault();
    if (!event.repeat) leave();
  };
  dialog.oncancel = event => { event.preventDefault(); leave(); };
  dialog.onclose = () => request.abort();

  function working(operation?: typeof busy) {
    busy = operation;
    actions.inert = Boolean(busy);
    body.inert = modes.inert = Boolean(busy || dismissPrompt);
    if (operation) close.focus();
  }

  async function write(change: PresetWrite) {
    if (busy) return;
    working("write");
    message(t("preset.working"));
    try {
      await setup.writePreset(change, request.signal);
    } catch (error) {
      if (!dialog.open) return;
      if (change.action === "copy" && error instanceof MuxCallError && error.kind === "outcome_unknown") {
        dialog.close();
        onChange("refresh", change.id, t("preset.copyUnconfirmed", {id: change.id}));
        return;
      }
      working();
      dismissPrompt?.();
      message(editFailure(error));
      if (change.action !== "copy" && error instanceof MuxCallError &&
          (error.kind === "outcome_unknown" || (error.detail as {code?: string})?.code === "conflict")) {
        const reload = button(t("preset.reload"), () => {
          if (dirty) confirm(t("preset.discardPrompt"), t("preset.discard"), () => void load());
          else void load();
        });
        actions.replaceChildren(reload);
        reload.focus();
      }
      return;
    }
    if (!dialog.open) return;
    dialog.close();
    onChange(change.action, change.id);
  }

  function copy() {
    const form = doc.createElement("form");
    const label = doc.createElement("label");
    const input = doc.createElement("input");
    input.className = "rsi-input";
    input.required = true;
    input.maxLength = 255;
    input.pattern = "[a-z0-9](?:[a-z0-9]|-)*";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.autocapitalize = "none";
    input.value = id.length <= 250 ? id + "-copy" : "";
    label.append(t("preset.copyTitle"), input);
    const hint = doc.createElement("small");
    hint.id = "rsi-preset-id-hint";
    hint.textContent = t("preset.idHint");
    input.setAttribute("aria-describedby", hint.id);
    const create = button(t("preset.create"), null, "rsi-btn-primary");
    create.type = "submit";
    form.onsubmit = event => {
      event.preventDefault();
      if (active(form)) void write({action: "copy", id: input.value, name: input.value, source: id});
    };
    form.append(label, hint, create);
    actions.replaceChildren(form);
    input.focus();
    input.select();
  }

  async function load() {
    dirty = false;
    modes.replaceChildren();
    body.replaceChildren();
    actions.replaceChildren();
    message(t("files.loading"));
    try {
      const source = await setup.readPresetDocument(id, request.signal);
      if (dialog.open) present(source);
    } catch (error) {
      if (dialog.open) message(editFailure(error));
    }
  }

  function present(source: PresetSource) {
    message();
    dialog.classList.toggle("is-source", !source.revision);
    if (source.revision) return edit(source, source.revision);
    title.textContent = systemPreset ? t("preset.view") + " · " + name : name + " · TOML";
    const text = doc.createElement("pre");
    text.tabIndex = 0;
    text.setAttribute("role", "region");
    if (systemPreset) text.setAttribute("aria-label", name + " · TOML");
    else text.setAttribute("aria-labelledby", title.id);
    text.textContent = source.content;
    body.append(text);
    const done = button(t("settings.close"), leave);
    done.autofocus = true;
    actions.append(button(t("preset.copy"), copy, "rsi-btn-ghost"), done);
  }

  function edit(source: PresetSource, expected: string) {
    title.textContent = name;
    let {content, controls} = source;
    let visual = controls.length > 0;
    const changes = new Map<string, boolean>();
    const switches = doc.createElement("div");
    switches.className = "rsi-preset-switches";
    body.append(switches);
    const text = doc.createElement("textarea");
    text.setAttribute("aria-label", "TOML");
    text.spellcheck = false;
    text.autocapitalize = "none";
    // Textarea values use LF even for a CRLF source. Keep original bytes for switch-only edits.
    const displayed = (value: string) => value.replace(/\r\n?/g, "\n");
    const opened = displayed(source.content);
    text.oninput = update;
    function draft(): AgentPresetDraft {
      if (changes.size) return {content, changes: Object.fromEntries(changes)};
      if (visual || !dirty) return {content};
      const value = text.value;
      return {content: value === displayed(content) ? content : value};
    }
    const save = button(t("preset.save"), () => void write({action: "edit", id, expected, draft: draft()}), "rsi-btn-primary");
    const remove = button(t("preset.delete"), () => confirm(
      t("preset.remove", {name}), t("preset.delete"), () => void write({action: "delete", id, expected}),
    ), "rsi-btn-ghost");
    actions.append(remove, save);
    const plugins = button(t("preset.visual"), () => void switchTo(true));
    const toml = button("TOML", () => void switchTo(false));
    modes.append(plugins, toml);

    function update() {
      dirty = visual
        ? changes.size > 0 || content !== source.content
        : text.textLength !== opened.length || text.value !== opened;
      save.disabled = !dirty;
    }

    function render() {
      plugins.setAttribute("aria-pressed", String(visual));
      toml.setAttribute("aria-pressed", String(!visual));
      switches.hidden = !visual;
      text.hidden = visual;
      if (!visual && !text.isConnected) {
        text.value = content;
        body.append(text);
      }
      update();
      if (!visual || switches.firstChild) return;
      const scope = doc.createElement("p");
      scope.textContent = t("preset.scope");
      switches.append(scope);
      for (const control of controls) {
        const label = doc.createElement("label");
        const name = doc.createElement("strong");
        name.textContent = control.id;
        const plugin = doc.createElement("code");
        plugin.textContent = control.plugin;
        const input = doc.createElement("input");
        input.type = "checkbox";
        input.checked = control.enabled;
        input.onchange = () => {
          if (input.checked === control.enabled) changes.delete(control.id);
          else changes.set(control.id, input.checked);
          update();
        };
        label.append(name, plugin, input);
        switches.append(label);
      }
    }

    async function switchTo(next: boolean) {
      if (busy || next === visual) return;
      const previous = controls;
      const current = draft();
      if (!dirty) {
        ({content, controls} = source);
      } else if (current.changes || current.content !== content) {
        working("form");
        try {
          const form = await setup.presetForm(current, request.signal);
          if (!dialog.open) return;
          content = form.content ?? current.content;
          controls = form.controls;
          changes.clear();
        } catch (error) {
          if (dialog.open) message(editFailure(error));
          return;
        } finally {
          working();
        }
      }
      if (controls !== previous) {
        switches.replaceChildren();
        if (!next && text.isConnected) text.value = content;
      }
      if (next && !controls.length) { message(t("preset.emptyForm")); return; }
      if (save.isConnected) message();
      visual = next;
      render();
      (visual ? plugins : toml).focus();
    }
    render();
  }

  present(initial);
  dialog.showModal();
}
