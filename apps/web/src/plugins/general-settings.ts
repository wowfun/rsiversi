import { requiresCodingTools } from "../models/setup-store.ts";
import { chatImportRow } from "./chat-import.ts";
import type { LocalLauncher } from "../features/open-in-app/open-in-app.ts";
import { deviceLocale, localeStore, t, type LocaleCode } from "../kernel/i18n.ts";
import type { SlotName, SlotRegistry } from "../kernel/slots.ts";
import { FONT_FAMILY_INPUT_LENGTH, FONT_SIZES, FONT_FAMILIES, fontFamilies, type Appearance, type FontFamilyKey, type FontSizeKey } from "../kernel/theme.ts";
import { PERMISSION_PRESETS, confirmFullAccess } from "../features/composer/permission-presets.ts";
import { icon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { TRANSCRIPT_VIEWS, clientDefaults, type ClientPreferenceSnapshot, type ComposerKeys, type DisplayPreferences } from "../models/client-preferences.ts";

function applyLabel(el: HTMLElement, key: string) {
  const version = key === "settings.clientVersion" && el.ownerDocument.documentElement.dataset.rsiVersion;
  const text = version ? t(key, {version}) : t(key);
  const attribute = el.dataset.settingLabelAttribute;
  if (attribute === "placeholder" || attribute === "aria-label") el.setAttribute(attribute, text);
  else el.textContent = text;
}

function settingLabel(el: HTMLElement, key: string, attribute?: "placeholder" | "aria-label") {
  el.dataset.settingLabel = key;
  if (attribute) el.dataset.settingLabelAttribute = attribute;
  applyLabel(el, key);
  return el;
}

export function localizeGeneralSettings(panel: HTMLElement) {
  for (const el of panel.querySelectorAll<HTMLElement>("[data-setting-label]")) applyLabel(el, el.dataset.settingLabel!);
}

function mountList(container: HTMLElement, slots: SlotRegistry, name: SlotName) {
  const show = slotList<true>(container, slots, name, (item, host) =>
    slots.mountContribution(item, host, `${name}:${item.pluginId}:${item.id}`, undefined, "root"), {
      tag: "div",
      focusOnRemoval(el) {
        el.closest("dialog[open]")?.querySelector<HTMLElement>('.rsi-settings-tabs [aria-selected="true"]')?.focus();
      },
    });
  show(true);
  return () => show(undefined);
}

function wrapSettingsSelect(doc: Document, select: HTMLSelectElement) {
  const wrap = doc.createElement("span");
  wrap.className = "rsi-select-wrap";
  wrap.append(select, icon(doc, "chevron-down"));
  return wrap;
}

export function renderGeneralSettings(panel: HTMLElement, slots: SlotRegistry) {
  const doc = panel.ownerDocument;
  const title = doc.createElement("h3");
  title.className = "rsi-settings-title";
  settingLabel(title, "settings.tab.general");
  const groups = doc.createElement("div");
  groups.className = "rsi-settings-groups";
  panel.append(title, groups);
  return mountList(groups, slots, "settings.general.group");
}

function documentAction(host: HTMLElement, launcher: LocalLauncher) {
  const doc = host.ownerDocument;
  const button = doc.createElement("button");
  button.type = "button";
  button.className = "rsi-btn";
  button.dataset.action = "open-settings-file";
  const status = doc.createElement("span");
  status.setAttribute("role", "status");
  host.className = "rsi-settings-document";
  host.append(status, button);
  let error: string | null = null;
  function localize() {
    button.textContent = t("settings.openDocument");
    status.textContent = error ? t(error) : "";
  }
  function update() {
    const {settingsDocument, busy} = launcher.state.getSnapshot();
    host.hidden = !settingsDocument;
    button.setAttribute("aria-disabled", String(busy));
  }
  button.onclick = async () => {
    if (launcher.state.getSnapshot().busy) return;
    error = null;
    status.textContent = "";
    error = await launcher.openSettings() ?? null;
    localize();
  };
  localize();
  update();
  const stop = launcher.state.subscribe(update);
  void launcher.loadSettings();
  const stopLocale = localeStore.subscribe(localize);
  return () => {
    button.onclick = null;
    stop();
    stopLocale();
  };
}

export function registerGeneralSettings(
  slots: SlotRegistry, shortcuts: HTMLButtonElement, openShortcuts: () => void,
  controller: WorkbenchController, launcher: LocalLauncher, desktop: boolean, browserEnabled: () => boolean,
) {
  const builtins = slots.forGeneration("rsi.settings.general", "rsi.settings.general");
  function group(id: string, order: number, label: string, items: SlotName) {
    return builtins.register({slot:"settings.general.group", id, order, render(host) {
      const doc = host.ownerDocument;
      host.className = "rsi-preferences-group";
      const section = doc.createElement("section");
      const title = doc.createElement("h4");
      title.className = "rsi-preferences-title";
      title.id = "rsi-preferences-" + id;
      settingLabel(title, label);
      const card = doc.createElement("div");
      card.className = "rsi-preferences";
      section.setAttribute("aria-labelledby", title.id);
      section.append(title, card);
      host.append(section);
      return mountList(card, slots, items);
    }});
  }
  const registrations = [
    builtins.register({slot:"settings.action", id:"open-settings-file", order:0, render:host => documentAction(host, launcher)}),
    group("preferences", 10, "settings.preferences", "settings.general.item"),
    group("display", 20, "settings.display", "settings.general.group.display.item"),
    group("interaction", 30, "settings.interaction", "settings.general.group.interaction.item"),
    group("notifications", 40, "settings.notifications", "settings.general.group.notifications.item"),
    group("data", 50, "settings.data", "settings.general.group.data.item"),
    group("updates", 60, "settings.updates", "settings.general.group.updates.item"),
    builtins.register({slot:"settings.general.item", id:"language", order:0, render:host => languageRow(host, controller)}),
    builtins.register({slot:"settings.general.item", id:"appearance", order:10, render:host => appearanceRow(host, controller)}),
    builtins.register({slot:"settings.general.item", id:"font-size", order:11, render:host => fontSizeRow(host, controller)}),
    builtins.register({slot:"settings.general.group.display.item", id:"default-permission", order:10,
      render:host => permissionRow(host, controller)}),
    builtins.register({slot:"settings.general.group.display.item", id:"transcript-view", order:12, render:host => transcriptViewRows(host, controller)}),
    displaySelectSetting("performance-usage", 30, "performance_usage", "settings.performance.title", "settings.performance.description", [
      ["compact", "settings.performance.compact"],
      ["detailed", "settings.performance.detailed"],
    ]),
    composerSetting("submit_key", ["enter", "mod_enter"], 0),
    composerSetting("busy_submit", ["queue", "steer"], 10),
    builtins.register({slot:"settings.general.group.interaction.item", id:"shortcuts", order:20, render(host) {
      const doc = host.ownerDocument;
      host.className = "rsi-shortcut-setting";
      const text = doc.createElement("div");
      const description = doc.createElement("p");
      description.id = "rsi-shortcuts-description";
      settingLabel(description, "shortcuts.description");
      text.append(settingLabel(doc.createElement("span"), "shortcuts.title"), description);
      settingLabel(shortcuts, "shortcuts.edit");
      shortcuts.setAttribute("aria-describedby", description.id);
      shortcuts.onclick = openShortcuts;
      host.append(text, shortcuts);
      return () => { shortcuts.onclick = null; };
    }}),
  ];
  function displaySelectSetting<K extends keyof DisplayPreferences>(
    id: string,
    order: number,
    key: K,
    titleKey: string,
    descKey: string,
    options: readonly (readonly [DisplayPreferences[K], string])[],
  ) {
    return builtins.register({slot:"settings.general.group.display.item", id, order, render(host) {
      const {field, select, sync} = buildDisplaySelectField(host.ownerDocument, key, titleKey, descKey, options, controller);
      host.append(field);
      sync();
      const stop = controller.preferences.displayStore.subscribe(sync);
      return () => { select.onchange = null; stop(); };
    }});
  }
  function bindChoice(
    host: HTMLElement, control: HTMLSelectElement | HTMLInputElement,
    show: (values: ClientPreferenceSnapshot["value"]) => void, save: () => Promise<void>,
  ) {
    const {preferences, setup} = controller;
    const sync = () => {
      const profile = preferences.store.getSnapshot();
      host.hidden = !profile.version;
      control.disabled = !setup.store.getSnapshot().allowed;
      show(profile);
    };
    control.onchange = async () => { await save(); sync(); };
    sync();
    const releasePreferences = preferences.store.subscribe(sync);
    const releaseAccess = setup.store.subscribe(sync);
    return () => { control.onchange = null; releasePreferences(); releaseAccess(); };
  }
  function composerSetting<K extends keyof ComposerKeys>(key: K, values: ComposerKeys[K][], order: number) {
    return builtins.register({slot:"settings.general.group.interaction.item", id:key, order, render(host) {
      const doc = host.ownerDocument;
      const field = doc.createElement("div");
      field.className = "rsi-field";
      const label = doc.createElement("label");
      const select = doc.createElement("select");
      select.className = "rsi-select";
      label.htmlFor = select.id = "rsi-setting-" + key;
      settingLabel(label, "settings." + key);
      for (const value of values) {
        const option = doc.createElement("option");
        option.value = value;
        settingLabel(option, "settings." + value);
        select.append(option);
      }
      field.append(label, wrapSettingsSelect(doc, select));
      host.append(field);
      return bindChoice(host, select, ({web}) => { select.value = web[key]; }, async () => {
        const value = values[select.selectedIndex];
        if (value !== undefined) await controller.preferences.save("web", key, value);
      });
    }});
  }
  async function changeCodingTools(enabled: boolean) {
    await controller.preferences.setOption("coding_tools", enabled);
    const stillOff = () => controller.preferences.store.getSnapshot().coding_tools === false &&
      controller.setup.store.getSnapshot().allowed;
    if (enabled || !stillOff()) return;
    try {
      const catalog = await controller.setup.readAgentPresets();
      const selected = catalog.presets.find(row => row.id === catalog.default);
      if (!selected || !requiresCodingTools(selected) || !stillOff()) return;
      if (!catalog.presets.some(row => row.id === "standard" && !row.broken)) {
        throw new Error(t("preset.standardUnavailable"));
      }
      await controller.setup.setDefaultPreset("standard", catalog.version);
    } catch (error) {
      controller.store.setState(s => ({...s, lastError:error instanceof Error ? error.message : String(error)}));
    }
  }

  function switchSetting(
    slot: SlotName, key: "desktop_tray" | "coding_tools" | "action_cards_enabled",
    order: number, title: string, description?: string,
  ) {
    const id = key.replaceAll("_","-");
    return builtins.register({slot, id, order, render(host) {
      const doc = host.ownerDocument;
      const label = doc.createElement("label");
      label.className = "rsi-field rsi-preference-switch";
      const text = doc.createElement("span");
      text.className = "rsi-field-text";
      const toggle = doc.createElement("input");
      toggle.type = "checkbox";
      toggle.setAttribute("role","switch");
      toggle.id = "rsi-setting-" + id;
      const name = settingLabel(doc.createElement("span"), title);
      name.id = toggle.id + "-label";
      toggle.setAttribute("aria-labelledby", name.id);
      text.append(name);
      if (description) {
        const help = settingLabel(doc.createElement("small"), description);
        help.id = toggle.id + "-help";
        toggle.setAttribute("aria-describedby", help.id);
        text.append(help);
      }
      label.append(text, toggle);
      host.append(label);
      return bindChoice(host, toggle, values => { toggle.checked = values[key] ?? clientDefaults[key]; },
        () => key === "coding_tools" ? changeCodingTools(toggle.checked) : controller.preferences.setOption(key, toggle.checked));
    }});
  }
  if (desktop) registrations.push(switchSetting("settings.general.item", "desktop_tray", 15, "settings.desktopTray"));
  registrations.push(
    switchSetting("settings.general.group.display.item", "coding_tools", 15, "settings.codingTools", "settings.codingToolsHelp"),
    switchSetting("settings.general.group.interaction.item", "action_cards_enabled", 30, "settings.actionCards", "settings.actionCardsHelp"),
    builtins.register({slot:"settings.general.group.interaction.item", id:"link-opening", order:15, render(host) {
      if (!browserEnabled()) { host.hidden = true; return; }
      const options = [["sidebar","settings.linksSidebar"],["new-tab","settings.linksNewTab"]] as const;
      const {field, select} = preferenceSelect(host.ownerDocument, "link-opening", "settings.links", "settings.linksHelp", options);
      host.append(field);
      return bindChoice(host, select, values => { select.value = values.link_opening ?? clientDefaults.link_opening; }, async () => {
        const value = options[select.selectedIndex]?.[0];
        if (value) await controller.preferences.setOption("link_opening", value);
      });
    }}),
  );
  let removeImport: (() => void) | undefined;
  function syncImport() {
    removeImport?.();
    removeImport = controller.hostOwner.getSnapshot() ? builtins.register({
      slot:"settings.general.group.data.item", id:"chat-import", order:0,
      render:host => chatImportRow(host, controller),
    }) : undefined;
  }
  syncImport();
  registrations.push(controller.hostOwner.subscribe(syncImport), () => removeImport?.());

  const version = shortcuts.ownerDocument.documentElement.dataset.rsiVersion;
  if (version) registrations.push(builtins.register({
    slot:"settings.general.group.updates.item", id:"current-version", order:101, render(host) {
      host.className = "rsi-client-version";
      settingLabel(host, "settings.clientVersion");
    },
  }));
  return () => { for (const remove of registrations) remove(); };
}

function languageRow(host: HTMLElement, controller: WorkbenchController) {
  const doc = host.ownerDocument;
  const langSelect = doc.createElement("select");
  langSelect.className = "rsi-select";
  // A selected placeholder lets the user explicitly choose the device's current language.
  const provisional = doc.createElement("option");
  provisional.value = "";
  provisional.hidden = provisional.disabled = true;
  langSelect.append(provisional);
  for (const code of ["en", "zh-CN"] as const) {
    const opt = doc.createElement("option");
    opt.value = code;
    opt.textContent = code === "zh-CN" ? "简体中文" : "English";
    if (code === deviceLocale) provisional.textContent = opt.textContent;
    langSelect.appendChild(opt);
  }
  function sync() {
    const {locale, version} = controller.preferences.store.getSnapshot();
    langSelect.value = locale ?? "";
    langSelect.disabled = !version || !controller.setup.store.getSnapshot().allowed;
  }
  langSelect.onchange = () => { void controller.preferences.saveLocale(langSelect.value as LocaleCode); };
  const field = doc.createElement("div");
  field.className = "rsi-field";
  const label = doc.createElement("label");
  label.htmlFor = langSelect.id = "rsi-setting-lang";
  settingLabel(label, "settings.language");
  field.append(label, wrapSettingsSelect(doc, langSelect));
  host.append(field);
  sync();
  const preferences = controller.preferences.store.subscribe(sync);
  const access = controller.setup.store.subscribe(sync);
  return () => { langSelect.onchange = null; preferences(); access(); };
}

function appearanceRow(host: HTMLElement, controller: WorkbenchController) {
  host.className = "rsi-appearance-row";
  const doc = host.ownerDocument;
  const themes = doc.createElement("fieldset");
  const legend = doc.createElement("legend");
  settingLabel(legend, "settings.theme");
  const choices = doc.createElement("div");
  choices.className = "rsi-theme-choices";
  for (const pref of ["light", "dark", "system"] as const) {
    const label = doc.createElement("label");
    const radio = doc.createElement("input");
    radio.type = "radio";
    radio.name = "rsi-theme";
    radio.id = "rsi-theme-" + pref;
    radio.value = pref;
    label.append(radio, icon(doc, pref), settingLabel(doc.createElement("span"), `settings.theme.${pref}`));
    choices.append(label);
  }
  themes.onchange = event => {
    void controller.preferences.setTheme((event.target as HTMLInputElement).value as Appearance["theme"]);
  };
  themes.append(legend, choices);
  host.append(themes);
  function sync() {
    const {appearance, version} = controller.preferences.store.getSnapshot();
    themes.disabled = !version || !controller.setup.store.getSnapshot().allowed;
    const radio = choices.querySelector<HTMLInputElement>("#rsi-theme-" + appearance.theme)!;
    if (!radio.checked) radio.checked = true;
  }
  sync();
  const preference = controller.preferences.store.subscribe(sync);
  const access = controller.setup.store.subscribe(sync);
  return () => { themes.onchange = null; preference(); access(); };
}

function fontSizeRow(host: HTMLElement, controller: WorkbenchController) {
  const doc = host.ownerDocument;
  let settings = controller.preferences.store.getSnapshot().appearance;
  const fields = new Map<keyof typeof settings, HTMLInputElement>();
  const readOnly = () => !controller.preferences.store.getSnapshot().version || !controller.setup.store.getSnapshot().allowed;
  let locked = readOnly();
  function familyRow(key: FontFamilyKey) {
    const row = doc.createElement("div");
    row.className = "rsi-font-family-row";
    const input = doc.createElement("input");
    const label = doc.createElement("label");
    input.id = label.htmlFor = "rsi-setting-" + key;
    settingLabel(label, "settings." + key);
    input.maxLength = FONT_FAMILY_INPUT_LENGTH;
    input.spellcheck = false;
    input.autocomplete = "off";
    settingLabel(input, "settings.defaultFont", "placeholder");
    const field = FONT_FAMILIES[key].field;
    input.defaultValue = settings[field];
    input.readOnly = locked;
    input.setAttribute("aria-describedby", "rsi-font-list-help");
    input.onblur = async () => {
      const draft = input.value;
      if (draft === input.defaultValue || input.readOnly) return;
      const value = fontFamilies(draft);
      if (value !== settings[field]) await controller.preferences.save("appearance", field, value);
      if (input.value === draft) input.value = controller.preferences.store.getSnapshot().appearance[field];
    };
    input.onkeydown = event => {
      if (event.key === "Enter" && !event.isComposing && event.keyCode !== 229) input.blur();
    };
    fields.set(field, input);
    row.append(label, input);
    return row;
  }
  function sizeRow(key: FontSizeKey) {
    const spec = FONT_SIZES[key];
    const row = doc.createElement("div");
    row.className = "rsi-font-row";
    const label = doc.createElement("label");
    const input = doc.createElement("input");
    input.id = label.htmlFor = "rsi-setting-" + key;
    settingLabel(label, "settings." + key);
    input.type = "number";
    input.min = String(spec.min);
    input.max = String(spec.max);
    input.defaultValue = String(settings[spec.field]);
    input.readOnly = locked;
    input.onchange = async () => {
      const draft = input.value;
      const size = input.valueAsNumber;
      if (!input.readOnly && Number.isInteger(size) && size >= spec.min && size <= spec.max) {
        await controller.preferences.save("appearance", spec.field, size);
      }
      if (input.value === draft) input.valueAsNumber = controller.preferences.store.getSnapshot().appearance[spec.field];
    };
    const description = doc.createElement("small");
    description.id = input.id + "-help";
    settingLabel(description, "settings." + key + ".help");
    input.setAttribute("aria-describedby", description.id);
    const text = doc.createElement("div");
    text.append(label, description);
    const unit = doc.createElement("span");
    unit.textContent = "px";
    row.append(text, input, unit);
    fields.set(spec.field, input);
    return row;
  }
  const textSize = sizeRow("fontSize");
  const expanded = doc.createElement("div");
  expanded.id = "rsi-font-options";
  expanded.hidden = true;
  const toggle = doc.createElement("button");
  toggle.type = "button";
  toggle.className = "rsi-font-toggle";
  settingLabel(toggle, "settings.fontMore", "aria-label");
  toggle.setAttribute("aria-controls", expanded.id);
  toggle.setAttribute("aria-expanded", "false");
  toggle.onclick = () => {
    expanded.hidden = !expanded.hidden;
    if (!expanded.hidden && !expanded.hasChildNodes()) {
      const help = doc.createElement("small");
      help.id = "rsi-font-list-help";
      settingLabel(help, "settings.fontListHelp");
      expanded.append(help, familyRow("textFontFamily"), familyRow("codeFontFamily"), sizeRow("codeFontSize"),
        familyRow("terminalFontFamily"), sizeRow("terminalFontSize"));
    }
    toggle.setAttribute("aria-expanded", String(!expanded.hidden));
  };
  textSize.append(toggle);
  host.append(textSize, expanded);
  const sync = () => {
    const next = controller.preferences.store.getSnapshot().appearance;
    const nextLocked = readOnly();
    if (next === settings && locked === nextLocked) return;
    for (const [key, input] of fields) {
      if (locked !== nextLocked) {
        input.readOnly = nextLocked;
        if (nextLocked) input.value = String(next[key]);
      }
      if (next[key] === settings[key]) continue;
      const value = String(next[key]);
      if (input.value === input.defaultValue || doc.activeElement !== input || input.readOnly) input.value = value;
      input.defaultValue = value;
    }
    settings = next;
    locked = nextLocked;
  };
  const preference = controller.preferences.store.subscribe(sync);
  const access = controller.setup.store.subscribe(sync);
  return () => {
    toggle.onclick = null;
    for (const input of fields.values()) input.onblur = input.onkeydown = input.onchange = null;
    preference();
    access();
  };
}

function preferenceSelect(
  doc: Document, key: string, titleKey: string, descKey: string, options: readonly (readonly [string,string])[],
) {
  const field = doc.createElement("div");
  field.className = "rsi-field";
  const text = doc.createElement("div");
  text.className = "rsi-field-text";
  const label = doc.createElement("label");
  const desc = doc.createElement("small");
  const select = doc.createElement("select");
  select.className = "rsi-select";
  label.htmlFor = select.id = "rsi-setting-display-" + key;
  settingLabel(label, titleKey);
  settingLabel(desc, descKey);
  for (const [value, optKey] of options) {
    const option = doc.createElement("option");
    option.value = value;
    settingLabel(option, optKey);
    select.append(option);
  }
  text.append(label, desc);
  field.append(text, wrapSettingsSelect(doc, select));
  return {field, select, text};
}

function permissionRow(host: HTMLElement, controller: WorkbenchController) {
  const doc = host.ownerDocument;
  const {field, select, text} = preferenceSelect(doc, "default_permission",
    "settings.permission.title", "settings.permission.description",
    PERMISSION_PRESETS.map(([mode, label]) => [mode, label]));
  const status = doc.createElement("small");
  status.setAttribute("role", "status");
  text.append(status);
  host.append(field);

  const {setup} = controller;
  let dialog: HTMLDialogElement | undefined;
  const sync = () => {
    const {defaultPermission, allowed, agentSettingsVersion, busyOperation} = setup.store.getSnapshot();
    select.value = defaultPermission ?? "";
    select.disabled = !allowed || !agentSettingsVersion || Boolean(busyOperation);
    field.hidden = !agentSettingsVersion;
  };
  select.onchange = () => {
    const mode = PERMISSION_PRESETS[select.selectedIndex]?.[0];
    const before = setup.store.getSnapshot();
    sync();
    if (!mode || mode === before.defaultPermission) return;
    delete status.dataset.settingLabel;
    delete status.dataset.outcome;
    status.textContent = "";
    const save = async () => {
      const receipt = await setup.setDefaultPermission(mode);
      status.dataset.outcome = receipt.outcome;
      if (typeof receipt.message === "string") status.textContent = receipt.message;
      else settingLabel(status, receipt.message[0]);
    };
    if (mode !== "danger-full-access") void save();
    else dialog = confirmFullAccess(doc, true, confirmed => {
      dialog = undefined;
      if (!confirmed) return;
      if (before.agentSettingsVersion === setup.store.getSnapshot().agentSettingsVersion) void save();
      else {
        status.dataset.outcome = "failed";
        settingLabel(status, "settings.permission.changed");
      }
    });
  };
  sync();
  const unsubscribe = setup.store.subscribe(sync);
  return () => { select.onchange = null; unsubscribe(); dialog?.remove(); };
}

function buildDisplaySelectField<K extends keyof DisplayPreferences>(
  doc: Document,
  key: K,
  titleKey: string,
  descKey: string,
  options: readonly (readonly [DisplayPreferences[K], string])[],
  controller: WorkbenchController,
) {
  const {field, select} = preferenceSelect(doc, key, titleKey, descKey, options);
  const sync = () => {
    select.value = controller.preferences.displayStore.getSnapshot()[key];
  };
  select.onchange = () => {
    const chosen = options[select.selectedIndex]?.[0];
    if (chosen !== undefined) controller.preferences.setDisplay(key, chosen);
    sync();
  };
  return {field, select, sync};
}

function transcriptViewRows(host: HTMLElement, controller: WorkbenchController) {
  const doc = host.ownerDocument;
  const viewRow = buildDisplaySelectField(doc, "transcript_view", "settings.transcript.title",
    "settings.transcript.description", TRANSCRIPT_VIEWS, controller);
  const collapseRow = buildDisplaySelectField(doc, "collapse_timing", "settings.collapse.title", "settings.collapse.description", [
    ["completion", "settings.collapse.completion"],
    ["next-input", "settings.collapse.nextInput"],
  ], controller);
  const repliesRow = buildDisplaySelectField(doc, "folded_replies", "settings.foldedReplies.title", "settings.foldedReplies.description", [
    ["all", "settings.foldedReplies.all"],
    ["final", "settings.foldedReplies.final"],
  ], controller);
  host.append(viewRow.field, collapseRow.field, repliesRow.field);
  const sync = () => {
    viewRow.sync();
    collapseRow.sync();
    repliesRow.sync();
    repliesRow.field.hidden = controller.preferences.displayStore.getSnapshot().transcript_view === "verbose";
  };
  sync();
  const stop = controller.preferences.displayStore.subscribe(sync);
  return () => {
    viewRow.select.onchange = collapseRow.select.onchange = repliesRow.select.onchange = null;
    stop();
  };
}
