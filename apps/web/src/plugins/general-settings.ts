import { localeStore, setLocale, t, type LocaleCode } from "../kernel/i18n.ts";
import type { SlotName, SlotRegistry } from "../kernel/slots.ts";
import { FONT_FAMILY_INPUT_LENGTH, FONT_SIZES, setFontFamily, setFontSize, setThemePreference, themeStore, type FontFamilyKey, type FontSizeKey } from "../kernel/theme.ts";
import { icon } from "../primitives/icon.ts";
import { slotList } from "./slot-list.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import type { ComposerKeys } from "../models/composer-preferences.ts";

function mountList(container: HTMLElement, slots: SlotRegistry, name: SlotName) {
  const show = slotList<true>(container, slots, name, (item, host) =>
    slots.mountContribution(item, host, `${name}:${item.pluginId}:${item.id}`, undefined, "root"), "div");
  show(true);
  return () => show(undefined);
}

export function renderGeneralSettings(panel: HTMLElement, slots: SlotRegistry) {
  const doc = panel.ownerDocument;
  const title = doc.createElement("h3");
  title.className = "rsi-settings-title";
  title.textContent = t("settings.tab.general");
  const groups = doc.createElement("div");
  groups.className = "rsi-settings-groups";
  panel.append(title, groups);
  return mountList(groups, slots, "settings.general.group");
}

export function registerGeneralSettings(slots: SlotRegistry, shortcuts: HTMLButtonElement, controller: WorkbenchController) {
  const builtins = slots.forGeneration("rsi.settings.general", "rsi.settings.general");
  function group(id: string, order: number, label: string, items: SlotName) {
    return builtins.register({slot:"settings.general.group", id, order, render(host) {
      const doc = host.ownerDocument;
      host.className = "rsi-preferences-group";
      const section = doc.createElement("section");
      const title = doc.createElement("h4");
      title.className = "rsi-preferences-title";
      title.id = "rsi-preferences-" + id;
      title.textContent = t(label);
      const card = doc.createElement("div");
      card.className = "rsi-preferences";
      section.setAttribute("aria-labelledby", title.id);
      section.append(title, card);
      host.append(section);
      return mountList(card, slots, items);
    }});
  }
  const registrations = [
    group("preferences", 10, "settings.preferences", "settings.general.item"),
    group("display", 20, "settings.display", "settings.general.group.display.item"),
    group("interaction", 30, "settings.interaction", "settings.general.group.interaction.item"),
    group("notifications", 40, "settings.notifications", "settings.general.group.notifications.item"),
    group("data", 50, "settings.data", "settings.general.group.data.item"),
    group("updates", 60, "settings.updates", "settings.general.group.updates.item"),
    builtins.register({slot:"settings.general.item", id:"language", order:0, render:languageRow}),
    builtins.register({slot:"settings.general.item", id:"appearance", order:10, render:appearanceRow}),
    builtins.register({slot:"settings.general.item", id:"font-size", order:11, render:fontSizeRow}),
    composerSetting("submit_key", ["enter", "mod_enter"], 0),
    composerSetting("busy_submit", ["queue", "steer"], 10),
    builtins.register({slot:"settings.general.group.interaction.item", id:"shortcuts", order:20, render(host) {
      const doc = host.ownerDocument;
      host.className = "rsi-shortcut-setting";
      const text = doc.createElement("div");
      const description = doc.createElement("p");
      description.id = "rsi-shortcuts-description";
      description.textContent = t("shortcuts.description");
      text.append(t("shortcuts.title"), description);
      shortcuts.textContent = t("shortcuts.edit");
      shortcuts.setAttribute("aria-describedby", description.id);
      host.append(text, shortcuts);
    }}),
  ];
  function composerSetting<K extends keyof ComposerKeys>(key: K, values: ComposerKeys[K][], order: number) {
    return builtins.register({slot:"settings.general.group.interaction.item", id:key, order, render(host) {
      const doc = host.ownerDocument;
      const field = doc.createElement("div");
      field.className = "rsi-field";
      const label = doc.createElement("label");
      const select = doc.createElement("select");
      select.className = "rsi-select";
      label.htmlFor = select.id = "rsi-setting-" + key;
      label.textContent = t("settings." + key);
      for (const value of values) {
        const option = doc.createElement("option");
        option.value = value;
        option.textContent = t("settings." + value);
        select.append(option);
      }
      field.append(label, select);
      host.append(field);
      const sync = () => {
        const {web, version} = controller.composer.store.getSnapshot();
        host.hidden = version === null;
        select.value = web[key];
        select.disabled = !controller.setup.store.getSnapshot().allowed;
      };
      select.onchange = async () => {
        const value = values[select.selectedIndex];
        if (value !== undefined) await controller.composer.save(key, value);
        sync();
      };
      sync();
      const preference = controller.composer.store.subscribe(sync);
      const access = controller.setup.store.subscribe(sync);
      return () => { preference(); access(); };
    }});
  }
  const version = shortcuts.ownerDocument.documentElement.dataset.rsiVersion;
  if (version) registrations.push(builtins.register({
    slot:"settings.general.group.updates.item", id:"current-version", order:101, render(host) {
      host.className = "rsi-client-version";
      host.textContent = t("settings.clientVersion", {version});
    },
  }));
  return () => { for (const remove of registrations) remove(); };
}

function languageRow(host: HTMLElement) {
  const doc = host.ownerDocument;
  const langSelect = doc.createElement("select");
  langSelect.className = "rsi-select";
  for (const code of ["en", "zh-CN"] as LocaleCode[]) {
    const opt = doc.createElement("option");
    opt.value = code;
    opt.textContent = code === "zh-CN" ? "简体中文" : "English";
    opt.selected = localeStore.getSnapshot() === code;
    langSelect.appendChild(opt);
  }
  langSelect.addEventListener("change", () => setLocale(langSelect.value as LocaleCode));
  const field = doc.createElement("div");
  field.className = "rsi-field";
  const label = doc.createElement("label");
  label.htmlFor = langSelect.id = "rsi-setting-lang";
  label.textContent = t("settings.language");
  field.append(label, langSelect);
  host.append(field);
}

function appearanceRow(host: HTMLElement) {
  host.className = "rsi-appearance-row";
  const doc = host.ownerDocument;
  const themes = doc.createElement("fieldset");
  const legend = doc.createElement("legend");
  legend.textContent = t("settings.theme");
  const choices = doc.createElement("div");
  choices.className = "rsi-theme-choices";
  let preference = themeStore.getSnapshot().preference ?? "system";
  for (const pref of ["light", "dark", "system"] as const) {
    const label = doc.createElement("label");
    const radio = doc.createElement("input");
    radio.type = "radio";
    radio.name = "rsi-theme";
    radio.id = "rsi-theme-" + pref;
    radio.checked = preference === pref;
    radio.addEventListener("change", () => setThemePreference(pref));
    label.append(radio, icon(doc, pref), t(`settings.theme.${pref}`));
    choices.append(label);
  }
  themes.append(legend, choices);
  host.append(themes);
  return themeStore.subscribe(() => {
    const next = themeStore.getSnapshot().preference ?? "system";
    if (next !== preference) choices.querySelector<HTMLInputElement>("#rsi-theme-" + next)!.checked = true;
    preference = next;
  });
}

function fontSizeRow(host: HTMLElement) {
  const doc = host.ownerDocument;
  let settings = themeStore.getSnapshot();
  const fields = new Map<FontSizeKey | FontFamilyKey, HTMLInputElement>();
  function familyRow(key: FontFamilyKey) {
    const row = doc.createElement("div");
    row.className = "rsi-font-family-row";
    const input = doc.createElement("input");
    const label = doc.createElement("label");
    input.id = label.htmlFor = "rsi-setting-" + key;
    label.textContent = t("settings." + key);
    input.maxLength = FONT_FAMILY_INPUT_LENGTH;
    input.spellcheck = false;
    input.autocomplete = "off";
    input.placeholder = t("settings.defaultFont");
    input.value = settings[key] ?? "";
    input.setAttribute("aria-describedby", "rsi-font-list-help");
    input.onblur = () => {
      if (input.value !== (settings[key] ?? "")) input.value = setFontFamily(key, input.value);
    };
    input.onkeydown = event => {
      if (event.key === "Enter" && !event.isComposing && event.keyCode !== 229) input.blur();
    };
    fields.set(key, input);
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
    label.textContent = t("settings." + key);
    input.type = "number";
    input.min = String(spec.min);
    input.max = String(spec.max);
    input.defaultValue = String(spec.initial);
    input.valueAsNumber = settings[key] ?? spec.initial;
    input.addEventListener("change", () => {
      if (!setFontSize(key, input.valueAsNumber)) input.valueAsNumber = settings[key] ?? spec.initial;
    });
    const description = doc.createElement("small");
    description.id = input.id + "-help";
    description.textContent = t("settings." + key + ".help");
    input.setAttribute("aria-describedby", description.id);
    const text = doc.createElement("div");
    text.append(label, description);
    const unit = doc.createElement("span");
    unit.textContent = "px";
    row.append(text, input, unit);
    fields.set(key, input);
    return row;
  }
  const textSize = sizeRow("fontSize");
  const expanded = doc.createElement("div");
  expanded.id = "rsi-font-options";
  expanded.hidden = true;
  const toggle = doc.createElement("button");
  toggle.type = "button";
  toggle.className = "rsi-font-toggle";
  toggle.setAttribute("aria-label", t("settings.fontMore"));
  toggle.setAttribute("aria-controls", expanded.id);
  toggle.setAttribute("aria-expanded", "false");
  toggle.onclick = () => {
    expanded.hidden = !expanded.hidden;
    if (!expanded.hidden && !expanded.hasChildNodes()) {
      const help = doc.createElement("small");
      help.id = "rsi-font-list-help";
      help.textContent = t("settings.fontListHelp");
      expanded.append(help, familyRow("textFontFamily"), familyRow("codeFontFamily"), sizeRow("codeFontSize"),
        familyRow("terminalFontFamily"), sizeRow("terminalFontSize"));
    }
    toggle.setAttribute("aria-expanded", String(!expanded.hidden));
  };
  textSize.append(toggle);
  host.append(textSize, expanded);
  return themeStore.subscribe(() => {
    const next = themeStore.getSnapshot();
    for (const [key, input] of fields) {
      if (next[key] !== settings[key]) input.value = String(next[key] ?? input.defaultValue);
    }
    settings = next;
  });
}
