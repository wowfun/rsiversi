import { showConfirmation } from "../features/composer/confirmation.ts";
import { localeStore, profileApplication, t } from "../kernel/i18n.ts";
import type { MuxClient } from "../kernel/mux-client.ts";
import { readProfilePage, setProfileLeaf, type ProfileCatalogPage } from "../models/plugin-catalog.ts";
import { icon } from "../primitives/icon.ts";
import { pluginControls } from "./plugin-controls.ts";

function requiresOsRuntimeDisclosure(leaf: string, plugin: string): boolean {
  return (
    plugin === "rsi.plugin.host" ||
    plugin === "rsi.node.runtime" ||
    leaf === "rsi-plugin-host" ||
    leaf === "node-runtime"
  );
}

export function mountPluginProfile(panel: HTMLElement, mux: MuxClient, back: () => void) {
  const doc = panel.ownerDocument;
  const lifetime = new AbortController();
  let selection = new AbortController();
  const {button, element} = pluginControls(doc);
  const backButton = button("", back, "rsi-btn-ghost rsi-plugin-back");
  const backLabel = element("span");
  backButton.append(icon(doc, "chevron-right"), backLabel);
  const heading = element("h2");
  const label = doc.createElement("label");
  label.className = "rsi-field";
  const caption = doc.createElement("span");
  const select = doc.createElement("select");
  select.className = "rsi-select";
  label.append(caption, select);
  label.hidden = true;

  const leaves = doc.createElement("fieldset");
  leaves.className = "rsi-profile-leaves";
  const rows = doc.createElement("div");
  const empty = doc.createElement("p");
  empty.className = "rsi-muted-note";
  empty.hidden = true;
  const save = doc.createElement("button");
  save.type = "button";
  save.className = "rsi-btn rsi-btn-primary";
  save.dataset.action = "apply-profile-leaves";
  save.hidden = true;
  const status = doc.createElement("p");
  status.setAttribute("role", "status");
  const changed = new Map<ProfileCatalogPage["leaves"][number]["target"], { enabled: boolean; plugin: string }>();

  // Keep the continuation beside its own control. Each click requests one page.
  function pager(textKey: string) {
    const button = doc.createElement("button");
    button.type = "button";
    button.className = "rsi-btn";
    button.hidden = true;
    const message = doc.createElement("p");
    message.setAttribute("role", "status");
    message.hidden = true;
    let key = textKey;
    function labels() { button.textContent = t(key); }
    async function read(signal: AbortSignal, fetchPage: () => Promise<ProfileCatalogPage>,
                        append: (page: ProfileCatalogPage) => void, next: (cursor: string) => void) {
      button.disabled = true;
      message.hidden = false;
      message.textContent = t("plugin.state.loading");
      try {
        const page = await fetchPage();
        if (signal.aborted) return;
        append(page);
        const cursor = page.next;
        button.hidden = !cursor;
        key = textKey;
        button.onclick = cursor ? () => next(cursor) : null;
        message.hidden = true;
      } catch (error) {
        if (signal.aborted) return;
        message.textContent = error instanceof Error ? error.message : String(error);
        key = "feedback.retry";
        button.hidden = false;
        button.onclick = () => void read(signal, fetchPage, append, next);
      } finally {
        if (!signal.aborted) {
          button.disabled = false;
          labels();
        }
      }
    }
    return {button, message, labels, read};
  }

  const profiles = pager("plugins.moreProfiles");
  const pages = pager("plugins.moreLeaves");
  leaves.append(rows, empty, pages.message, pages.button);
  const footer = doc.createElement("footer");
  footer.append(status, save);
  panel.append(backButton, heading, label, profiles.message, profiles.button, leaves, footer);
  let feedback: (() => string) | undefined;
  function showStatus() {
    status.textContent = feedback?.() ?? (save.hidden && rows.hasChildNodes() ? t("plugins.readOnly") : "");
  }
  function tell(message?: () => string) {
    feedback = message;
    showStatus();
  }

  function readLeaves(after: string | null) {
    const profile = select.value;
    const signal = selection.signal;
    void pages.read(signal, () => readProfilePage(mux, profile, after, signal), page => {
      for (const {target, plugin, allowed, enabled} of page.leaves) {
        const row = doc.createElement("label");
        row.className = "rsi-plugin-toggle";
        const box = doc.createElement("input");
        box.type = "checkbox";
        box.dataset.leaf = target.leaf;
        box.checked = enabled;
        box.disabled = !allowed.includes(enabled ? "disable" : "enable");
        if (!box.disabled) {
          save.hidden = false;
          box.addEventListener("change", () => {
            tell();
            if (box.checked === enabled) changed.delete(target);
            else changed.set(target, { enabled: box.checked, plugin });
            save.disabled = !changed.size;
          }, {signal});
        }
        const name = doc.createElement("span");
        name.textContent = target.leaf;
        if (plugin !== target.leaf) {
          const owner = doc.createElement("small");
          owner.textContent = plugin;
          name.append(owner);
        }
        row.append(box, name);
        rows.append(row);
      }
      empty.hidden = rows.hasChildNodes();
      showStatus();
    }, readLeaves);
  }
  function selectProfile() {
    selection.abort();
    selection = new AbortController();
    changed.clear();
    rows.replaceChildren();
    empty.hidden = true;
    save.hidden = true;
    save.disabled = true;
    pages.button.hidden = true;
    pages.button.onclick = null;
    readLeaves(null);
  }
  select.onchange = () => { selectProfile(); tell(); };

  function readProfiles(after: string | null) {
    const signal = lifetime.signal;
    void profiles.read(signal, () => readProfilePage(mux, null, after, signal), page => {
      for (const name of page.profiles) {
        const option = doc.createElement("option");
        option.textContent = name;
        select.append(option);
      }
      label.hidden = !select.options.length;
      if (!after) {
        if (select.value) selectProfile();
        else tell(() => t("settings.noProfile"));
      }
    }, readProfiles);
  }

  save.onclick = async () => {
    const enablingRuntime = [...changed.entries()].some(
      ([target, change]) => change.enabled && requiresOsRuntimeDisclosure(target.leaf, change.plugin),
    );
    if (enablingRuntime) {
      const confirmed = await new Promise<boolean>(resolve => {
        showConfirmation(
          doc,
          {
            action: "confirm-external-runtime",
            title: t("plugins.runtimeTrustTitle"),
            message: t("plugins.runtimeTrustMessage"),
            items: [
              t("plugins.runtimeTrustCreds"),
              t("plugins.runtimeTrustFs"),
              t("plugins.runtimeTrustExec"),
            ],
            confirm: t("plugins.runtimeTrustConfirm"),
            danger: true,
          },
          resolve,
        );
      });
      if (!confirmed || selection.signal.aborted) return;
    }
    leaves.disabled = select.disabled = save.disabled = true;
    tell(() => t("pluginSettings.saving"));
    const signal = selection.signal;
    try {
      let synced = true;
      let application = "";
      for (const [target, { enabled }] of changed) {
        const outcome = await setProfileLeaf(mux, target, enabled, signal);
        if (signal.aborted) return;
        if (outcome.state !== "saved") {
          tell(() => t(outcome.state === "failed" ? "plugins.saveRejected" : "plugins.saveUnconfirmed"));
          return;
        }
        application = outcome.application;
        synced &&= outcome.directory_synced;
      }
      tell(() => t("plugins.profileSaved") + " " + profileApplication(application, synced));
    } catch (error) {
      if (!signal.aborted) {
        const detail = error instanceof Error ? error.message : String(error);
        tell(() => detail);
      }
    } finally {
      if (!signal.aborted) {
        leaves.disabled = false;
        select.disabled = false;
        selectProfile();
        select.focus();
      }
    }
  };
  function labels() {
    backLabel.textContent = t("pluginSettings.back");
    heading.textContent = t("plugins.profile");
    caption.textContent = t("settings.profile");
    leaves.setAttribute("aria-label", t("plugins.profile"));
    save.textContent = t("settings.save");
    empty.textContent = t("plugins.noLeaves");
    showStatus();
    profiles.labels();
    pages.labels();
  }
  labels();
  const stopLocale = localeStore.subscribe(labels);
  readProfiles(null);
  return () => {
    select.onchange = null;
    save.onclick = profiles.button.onclick = pages.button.onclick = null;
    lifetime.abort();
    selection.abort();
    stopLocale();
  };
}
