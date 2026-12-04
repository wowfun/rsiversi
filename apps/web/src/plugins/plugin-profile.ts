import { localeStore, t } from "../kernel/i18n.ts";
import type { ProfileCatalogPage, SetupController } from "../models/setup-store.ts";

export function mountPluginProfile(panel: HTMLElement, setup: SetupController) {
  const doc = panel.ownerDocument;
  const lifetime = new AbortController();
  let selection = new AbortController();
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
  const changed = new Map<ProfileCatalogPage["leaves"][number]["target"], boolean>();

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
  leaves.append(rows, empty, pages.message, pages.button, save);
  panel.append(label, profiles.message, profiles.button, leaves, status);
  let statusKey = "";
  function tell(key: string) {
    statusKey = key;
    status.textContent = key && t(key);
  }

  function readLeaves(after: string | null) {
    const profile = select.value;
    const signal = selection.signal;
    void pages.read(signal, () => setup.readProfilePage(profile, after, signal), page => {
      for (const {target, plugin, allowed, enabled} of page.leaves) {
        const row = doc.createElement("label");
        row.className = "rsi-leaf-toggle";
        const box = doc.createElement("input");
        box.type = "checkbox";
        box.dataset.leaf = target.leaf;
        box.checked = enabled;
        box.disabled = !allowed.includes(enabled ? "disable" : "enable");
        box.onchange = () => {
          if (box.checked === enabled) changed.delete(target);
          else changed.set(target, box.checked);
          save.disabled = !changed.size;
        };
        row.append(box, target.leaf + " (" + plugin + ")");
        rows.append(row);
      }
      empty.hidden = rows.hasChildNodes();
      save.hidden = !rows.querySelector("input:enabled");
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
    readLeaves(null);
  }
  select.onchange = () => { tell(""); selectProfile(); };

  function readProfiles(after: string | null) {
    const signal = lifetime.signal;
    void profiles.read(signal, () => setup.readProfilePage(null, after, signal), page => {
      for (const name of page.profiles) {
        const option = doc.createElement("option");
        option.textContent = name;
        select.append(option);
      }
      label.hidden = !select.options.length;
      if (!after) {
        if (select.value) selectProfile();
        else tell("settings.noProfile");
      }
    }, readProfiles);
  }

  save.onclick = async () => {
    leaves.disabled = true;
    select.disabled = true;
    const signal = selection.signal;
    try {
      for (const [target, enabled] of changed) {
        const outcome = await setup.setProfileLeaf(target, enabled, signal);
        if (signal.aborted) return;
        if (outcome.state !== "saved") {
          tell(outcome.state === "failed" ? "plugins.saveRejected" : "plugins.saveUnconfirmed");
          return;
        }
      }
      tell("plugins.profileSaved");
    } catch (error) {
      if (!signal.aborted) {
        statusKey = "";
        status.textContent = error instanceof Error ? error.message : String(error);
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
    caption.textContent = t("settings.profile");
    leaves.setAttribute("aria-label", t("plugins.profile"));
    save.textContent = t("settings.save");
    empty.textContent = t("plugins.noLeaves");
    if (statusKey) tell(statusKey);
    profiles.labels();
    pages.labels();
  }
  labels();
  const stopLocale = localeStore.subscribe(labels);
  readProfiles(null);
  return () => {
    lifetime.abort();
    selection.abort();
    stopLocale();
  };
}
