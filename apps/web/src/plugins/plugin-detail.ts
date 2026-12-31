import type { SlotOutletController, SlotRegistry } from "../kernel/slots.ts";
import { t } from "../kernel/i18n.ts";
import type { InstalledWorkbenchComposition } from "./core-factories.ts";

type ConfigSubject =
  | {kind: "bundle"; pkg: {name: string; installed: true}}
  | {kind: "row"; row: {rowId: string; moduleName: string; enabled: boolean}};
type PluginSubject = ConfigSubject | {kind: "item"; pluginId: string; id: string};

export function focusPluginDetail(panel: HTMLElement) {
  const target = panel.querySelector("h2") ?? panel;
  target.tabIndex = -1;
  target.focus();
}

export function mountPluginDetail(
  panel: HTMLElement,
  handles: InstalledWorkbenchComposition["handles"],
  subject: PluginSubject,
  back: HTMLButtonElement,
) {
  const doc = panel.ownerDocument;
  const head = doc.createElement("div");
  head.className = "rsi-inline-row";
  const body = doc.createElement("div");
  const actions = doc.createElement("div");
  const badges = doc.createElement("div");
  const sections = doc.createElement("div");
  if (subject.kind === "bundle") head.append(back);
  head.append(actions, badges);
  panel.replaceChildren(head, body, sections);
  const options = {props:{subject}, focusOnRemoval:() => back.focus()};
  const preview = subject.kind === "item" ? handles["plugins.item.preview"]?.mountOutlet(
    panel.insertBefore(doc.createElement("div"), body), {entryKey:subject.id, focusOnRemoval:options.focusOnRemoval},
  ) : undefined;
  const controls = handles["plugins.detail.actions"]?.mountOutlet(actions, options);
  const tags = handles["plugins.detail.badge"]?.mountOutlet(badges, options);
  const tail = handles["plugins.detail.section"]?.mountOutlet(sections, options);
  return {
    body,
    dispose() {
      preview?.dispose();
      controls?.dispose();
      tags?.dispose();
      tail?.dispose();
    },
  };
}

export function mountPluginConfig(
  panel: HTMLElement,
  slots: SlotRegistry,
  handles: InstalledWorkbenchComposition["handles"],
  subject: ConfigSubject,
  back: HTMLButtonElement,
  statusTag: string,
) {
  const parts = mountPluginDetail(panel, handles, subject, back);
  const heading = panel.ownerDocument.createElement("div");
  const form = panel.ownerDocument.createElement("div");
  parts.body.append(heading, form);
  const release = slots.mountFactory("plugins.detail.shell", heading, {
    title:subject.kind === "row" ? subject.row.rowId : subject.pkg.name,
    description:subject.kind === "row" ? subject.row.moduleName : undefined,
    statusTag,
  }, {focusOnRemoval:() => back.focus()});
  const settings = subject.kind === "bundle" ? handles["plugins.bundle.settings"]?.mountOutlet(
    parts.body.appendChild(panel.ownerDocument.createElement("div")), {props:{subject}, focusOnRemoval:() => back.focus()},
  ) : undefined;
  const owner = subject.kind === "row" ? handles["plugins.row.config"] : handles["plugins.bundle.config"];
  let config: SlotOutletController;
  config = owner!.mountOutlet(form, {
    entryKey:subject.kind === "row" ? subject.row.moduleName + "#" + subject.row.rowId : subject.pkg.name,
    props:{view:"page"},
    fallback:() => panel.ownerDocument.createTextNode(t("pluginSettings.failed")),
    onSelection(view, hadFocus) {
      if (!view && config) back.click();
      else if (hadFocus) focusPluginDetail(panel);
    },
  });
  focusPluginDetail(panel);
  return () => {
    settings?.dispose();
    config.dispose();
    release();
    parts.dispose();
  };
}
