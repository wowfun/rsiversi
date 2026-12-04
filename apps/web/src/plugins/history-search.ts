import { t } from "../kernel/i18n.ts";
import type { WorkbenchController } from "../models/session-store.ts";
import { createUserMessageRenderer } from "../features/secret-mask/user-message.ts";

interface Coverage {
  discovery_complete: boolean;
  pending_sources: number;
  metadata_unavailable: boolean;
  capacity_limited: boolean;
  continuation: string | null;
}
interface Match {
  label: string;
  scope: { workspace: unknown; conversation: { kind: "native" | "external"; id: string } };
  hit: { preview: string };
}
interface Matches {
  kind: "matches";
  matches: Match[];
  next: object | null;
}
interface NavigationHit {
  session: string;
  path: string;
  metadata: { title: string | null };
}
type NavigationPin = { status: "available"; entry: NavigationHit } | { status: "missing" };

function matchesTitle(title: string, query: string): boolean {
  let pos = 0;
  for (const character of query) {
    pos = title.indexOf(character, pos);
    if (pos < 0) return false;
    pos += character.length;
  }
  return true;
}

export function openHistorySearch(root: HTMLElement, controller: WorkbenchController) {
  const doc = root.ownerDocument;
  const opener = doc.activeElement;
  const dialog = doc.createElement("dialog");
  dialog.className = "rsi-history-search";
  dialog.setAttribute("aria-labelledby", "rsi-history-title");
  const heading = doc.createElement("h2");
  heading.id = "rsi-history-title";
  heading.textContent = t("history.title");
  function button(text: string, action: () => void) {
    const el = doc.createElement("button");
    el.className = "rsi-btn";
    el.type = "button";
    el.textContent = text;
    el.addEventListener("click", action);
    return el;
  }
  const header = doc.createElement("header");
  header.append(heading, button(t("settings.close"), () => dialog.close()));
  const form = doc.createElement("form");
  const input = doc.createElement("input");
  input.type = "text";
  input.setAttribute("role", "searchbox");
  input.enterKeyHint = "search";
  input.className = "rsi-input";
  input.placeholder = t("history.query");
  input.setAttribute("aria-label", input.placeholder);
  input.autofocus = true;
  const submit = doc.createElement("button");
  submit.className = "rsi-btn";
  submit.textContent = t("history.search");
  form.append(input, submit);
  const recent = doc.createElement("div");
  recent.dataset.history = "recent";
  const status = doc.createElement("p");
  status.setAttribute("role", "status");
  const results = doc.createElement("div");
  results.dataset.history = "messages";
  const actions = doc.createElement("footer");
  dialog.append(header, form, recent, status, results, actions);
  root.append(dialog);
  const mask = createUserMessageRenderer();
  const range = { kind: "accessible_host" };
  const api = "/api/v2/rsi-history-api/5/history/";
  const sessions = controller.store.getSnapshot().sessions;
  const titles = new Map(sessions.map(s => [s.sessionId, s.title]));
  const index = sessions.map(item => ({ item, title: item.title.toLowerCase(), path: item.cwd.toLowerCase() }));
  let revision = 0;
  let titleTimer: number | undefined;
  let pendingTitles: AbortController | undefined;
  let coverage: Promise<{ progress: Coverage }> | undefined;
  function current(id: number) { return id === revision && dialog.open; }

  function select(id: string) {
    dialog.close();
    void controller.selectSession(id);
  }

  function cancelTitles() {
    window.clearTimeout(titleTimer);
    pendingTitles?.abort();
    pendingTitles = undefined;
  }

  function filterRecent(composing = false) {
    cancelTitles();
    revision++;
    const query = input.value.trim().toLowerCase();
    const found: {sessionId: string; title: string; cwd: string}[] = [];
    for (const {item, title, path} of index) {
      if (!query || matchesTitle(title, query) || path.includes(query)) found.push(item);
    }
    const positions = new Map(found.map((item, i) => [item.sessionId, i]));
    let start = 0;
    let next: object | null = null;
    function page(focusRow?: string) {
      const focused = focusRow ?? (recent.contains(doc.activeElement) ? (doc.activeElement as HTMLElement).dataset.sessionId : undefined);
      recent.replaceChildren();
      for (const item of found.slice(start, start + 32)) {
        const id = item.sessionId;
        const row = button(item.title, () => select(id));
        row.dataset.sessionId = id;
        row.title = item.cwd;
        recent.append(row);
        if (id === focused) row.focus();
      }
      if (start) recent.append(button(t("workspace.back"), () => { start -= 32; page(found[start]?.sessionId); }));
      if (found.length > start + 32 || next) {
        const more = button(t("history.moreTitles"), () => {
          if (found.length > start + 32) { start += 32; page(found[start]?.sessionId); }
          else { more.disabled = true; void searchTitles(next); }
        });
        more.dataset.action = "more-conversations";
        recent.append(more);
      }
    }
    const filter = {query, archived: false, workspace: {kind: "all"}};
    async function searchTitles(after: object | null) {
      const request = new AbortController();
      pendingTitles = request;
      const navigation = "/api/v2/rsi-navigation-api/16/navigation/";
      try {
        const [matches, pins] = await Promise.all([
          controller.mux.call<{entries: NavigationHit[]; next: object | null}>(
            navigation + "query/4/read", {filter, after}, request.signal),
          after ? undefined : controller.mux.call<{entries: NavigationPin[]}>(
            navigation + "pinned/4/read", filter, request.signal),
        ]);
        if (request.signal.aborted || !dialog.open) return;
        const previousCount = found.length;
        function include(hit: NavigationHit) {
          const title = hit.metadata.title ?? hit.session;
          titles.set(hit.session, title);
          const position = positions.get(hit.session) ?? found.length;
          positions.set(hit.session, position);
          found[position] = {sessionId: hit.session, title, cwd: hit.path};
        }
        for (const pin of pins?.entries ?? []) if (pin.status === "available") include(pin.entry);
        for (const hit of matches.entries) include(hit);
        next = matches.next;
        if (after && previousCount === start + 32 && found.length > previousCount) start += 32;
        const focus = after && (doc.activeElement === doc.body || recent.contains(doc.activeElement));
        page(focus ? found[previousCount]?.sessionId : undefined);
        if (focus && found.length === previousCount) {
          (recent.querySelector<HTMLElement>('[data-action="more-conversations"]') ?? input).focus();
        }
      } catch (error) {
        if (request.signal.aborted || !dialog.open) return;
        page();
        const notice = doc.createElement("p");
        notice.setAttribute("role", "status");
        notice.textContent = error instanceof Error ? error.message : String(error);
        recent.append(notice);
      } finally {
        if (pendingTitles === request) pendingTitles = undefined;
      }
    }
    page();
    if (query && !composing) titleTimer = window.setTimeout(() => void searchTitles(null), 250);
    submit.disabled = !query;
    form.removeAttribute("aria-busy");
    results.replaceChildren();
    actions.replaceChildren();
    status.textContent = "";
  }

  function failure(id: number, error: unknown) {
    if (current(id)) status.textContent = error instanceof Error ? error.message : String(error);
  }

  async function readOriginal(match: Match, offset = 0) {
    const id = ++revision;
    form.setAttribute("aria-busy", "true");
    actions.replaceChildren();
    try {
      const reply = await controller.mux.call<{ text: string; next_offset: number; has_more: boolean }>(
        api + "read/2/read", { operation: "read", scope: match.scope, hit: match.hit, offset },
      );
      if (!current(id)) return;
      if (!offset) {
        results.replaceChildren();
        status.textContent = match.label;
      }
      const text = doc.createElement("div");
      text.className = "rsi-history-excerpt";
      mask(text, reply.text);
      results.append(text);
      if (reply.has_more) actions.append(button(t("history.read"), () => void readOriginal(match, reply.next_offset)));
    } catch (error) { failure(id, error); }
    finally { if (current(id)) form.removeAttribute("aria-busy"); }
  }

  async function search(after: object | null = null, advance = false) {
    const query = input.value.trim();
    if (!query) return;
    const id = ++revision;
    form.setAttribute("aria-busy", "true");
    actions.replaceChildren();
    if (!after) results.replaceChildren();
    status.textContent = t("history.loading");
    try {
      if (!coverage || advance) {
        const previous = coverage ? (await coverage).progress.continuation : null;
        if (!current(id)) return;
        coverage = controller.mux.call<{ progress: Coverage }>(api + "discover/2/mutation", {
          operation: "discover", scope: range, after: previous,
        }).catch(error => { coverage = undefined; throw error; });
      }
      const { progress } = await coverage;
      if (!current(id)) return;
      const page = await controller.mux.call<Matches | {kind: "stale"; reason: string}>(api + "query/2/read", {
        operation: "query", scope: range, query, after,
      });
      if (!current(id)) return;
      if (page.kind === "stale") {
        results.replaceChildren();
        status.textContent = page.reason;
        return;
      }
      for (const match of page.matches) {
        const row = doc.createElement("div");
        const identity = match.scope.conversation;
        const title = titles.get(identity.id) ?? identity.id;
        const open = button(title, () => identity.kind === "native" ? select(identity.id) : void readOriginal(match));
        open.title = match.label;
        const excerpt = doc.createElement("p");
        mask(excerpt, match.hit.preview);
        row.append(open, excerpt);
        results.append(row);
      }
      const partial = !progress.discovery_complete || progress.pending_sources > 0 || progress.metadata_unavailable || progress.capacity_limited;
      status.textContent = partial ? t("history.partial") : results.childElementCount ? "" : t("history.none");
      if (page.next) actions.append(button(t("history.more"), () => void search(page.next)));
      if (partial) {
        const more = button(t("history.index"), () => void search(null, true));
        more.dataset.action = "index-history";
        actions.append(more);
      }
    } catch (error) { failure(id, error); }
    finally { if (current(id)) form.removeAttribute("aria-busy"); }
  }
  input.addEventListener("input", event => filterRecent((event as InputEvent).isComposing));
  input.addEventListener("compositionend", () => filterRecent());
  form.addEventListener("submit", event => { event.preventDefault(); void search(); });
  dialog.addEventListener("close", () => {
    cancelTitles();
    dialog.remove();
    if (opener instanceof HTMLElement && root.contains(opener)) opener.focus();
    else root.querySelector<HTMLElement>('[data-action="search-history"]')?.focus();
  }, { once: true });
  filterRecent();
  dialog.showModal();
}
