import { t } from "../kernel/i18n.ts";
import { HISTORY_API } from "../kernel/wire-contracts.ts";
import type { ConversationLabel, SessionSummaryItem, WorkbenchController } from "../models/session-store.ts";
import { createUserText } from "../features/secret-mask/user-message.ts";
import { conversationTitle, matchesTitle, readNavigationEntries, searchRow, workspaceLabels } from "../models/navigation.ts";
import { icon } from "../primitives/icon.ts";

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
  progress: Coverage;
  matches: Match[];
  next: object | null;
}

export function createHistorySearch(doc: Document, controller: WorkbenchController, close: (selected: boolean) => void) {
  const element = doc.createElement("search");
  element.className = "rsi-history-search";
  element.setAttribute("aria-label", t("history.title"));
  function button(text: string, action: () => void) {
    const el = doc.createElement("button");
    el.className = "rsi-btn";
    el.type = "button";
    el.textContent = text;
    el.addEventListener("click", action);
    return el;
  }
  const form = doc.createElement("form");
  const field = doc.createElement("div");
  field.className = "rsi-search-field";
  const input = doc.createElement("input");
  input.type = "text";
  input.setAttribute("role", "searchbox");
  input.enterKeyHint = "search";
  input.spellcheck = false;
  input.autocomplete = "off";
  const dismiss = button("", () => { cancel(); close(false); });
  dismiss.dataset.action = "close-search";
  dismiss.className = "rsi-btn-ghost";
  dismiss.title = t("history.close");
  dismiss.setAttribute("aria-label", dismiss.title);
  dismiss.append(icon(doc, "close"));
  field.append(icon(doc, "search"), input, dismiss);
  const submit = doc.createElement("button");
  submit.type = "submit";
  submit.className = "rsi-btn-ghost";
  submit.textContent = t("history.search");
  const archiveFilter = doc.createElement("label");
  const archived = doc.createElement("input");
  archived.type = "checkbox";
  archiveFilter.append(archived, doc.createTextNode(t("archive.show")));
  const controlsBar = doc.createElement("div");
  controlsBar.className = "rsi-history-controls";
  controlsBar.append(archiveFilter, submit);
  const scroll = doc.createElement("div");
  scroll.className = "rsi-history-results";
  const recent = doc.createElement("div");
  recent.dataset.history = "recent";
  const titleSkeleton = doc.createElement("div");
  titleSkeleton.className = "rsi-history-title-skeleton";
  titleSkeleton.setAttribute("aria-hidden", "true");
  titleSkeleton.hidden = true;
  const skelDot = doc.createElement("span");
  const skelBars = doc.createElement("div");
  skelBars.append(doc.createElement("span"), doc.createElement("span"));
  titleSkeleton.append(skelDot, skelBars);
  const status = doc.createElement("p");
  status.setAttribute("role", "status");
  const results = doc.createElement("div");
  results.dataset.history = "messages";
  const actions = doc.createElement("footer");
  scroll.append(recent, titleSkeleton, status, results, actions);
  form.append(field, scroll, controlsBar);
  element.append(form);
  const {render:mask, conceal} = createUserText();
  function clearResults() {
    conceal();
    results.replaceChildren();
  }
  const range = { kind: "accessible_host" };
  const api = `/api/v2/${HISTORY_API}/history/`;
  const titles = new Map<string, ConversationLabel>();
  type Row = ConversationLabel & {cwd: string};
  function indexSessions(sessions: SessionSummaryItem[]) {
    return sessions.map(item => {
      const {sessionId, title, draftKind, cwd} = item;
      titles.set(sessionId, item);
      return {item, title:conversationTitle(title, draftKind).toLowerCase(), path:cwd.toLowerCase(), id:sessionId.toLowerCase()};
    });
  }
  let sessions = controller.store.getSnapshot().sessions;
  let index: ReturnType<typeof indexSessions> | undefined;
  let cachedWsSource: readonly unknown[] | undefined;
  let cachedWsMap: ReturnType<typeof workspaceLabels> | undefined;
  let cachedWsPathMap: Map<string, string> | undefined;
  let titleTimer: number | undefined;
  let pending: AbortController | undefined;
  let lastRecentKey = "";

  function select(item: ConversationLabel | string) {
    cancel();
    close(true);
    void controller.selectSession(item);
  }

  function cancel() {
    window.clearTimeout(titleTimer);
    titleTimer = undefined;
    titleSkeleton.hidden = true;
    pending?.abort();
    pending = undefined;
  }

  function begin() {
    cancel();
    pending = new AbortController();
    return pending.signal;
  }

  function filterRecent(composing = false) {
    cancel();
    const query = input.value.trim().toLowerCase();
    const nextPlaceholder = t(archived.checked ? "archive.query" : "nav.searchPlaceholder");
    if (input.placeholder !== nextPlaceholder) {
      input.placeholder = nextPlaceholder;
      input.setAttribute("aria-label", nextPlaceholder);
    }
    const currentSessions = controller.store.getSnapshot().sessions;
    if (sessions !== currentSessions) {
      sessions = currentSessions;
      index = undefined;
      titles.clear();
      lastRecentKey = "";
    }
    let found: Row[] = [];
    if (!archived.checked) {
      if (query) {
        index ??= indexSessions(sessions);
        for (const row of index) {
          if (matchesTitle(row.title, query) || row.path.includes(query) || row.id.includes(query)) found.push(row.item);
        }
      } else found = sessions;
    }
    if (recent.hidden) recent.hidden = false;
    if (scroll.scrollTop !== 0) scroll.scrollTop = 0;
    let positions: Map<string, number> | undefined;
    let start = 0;
    let next: object | null = null;
    let canRestore = false;
    function page(focusRow?: string) {
      const focused = focusRow ?? (recent.contains(doc.activeElement) ? (doc.activeElement as HTMLElement).dataset.sessionId : undefined);
      const snap = controller.store.getSnapshot();
      const wsList = snap.workspaces ?? [];
      const activeId = snap.activeSessionId;
      const end = Math.min(start + 32, found.length);
      const canMemo = !archived.checked && !canRestore && !next && start === 0 && found.length <= 32;
      let nextKey = "";
      if (canMemo) {
        nextKey = `${activeId ?? ""}|${wsList.length}`;
        for (let i = start; i < end; ++i) {
          const item = found[i]!;
          nextKey += `\n${item.sessionId}:${item.title ?? ""}:${item.draftKind ?? ""}:${item.cwd ?? ""}`;
        }
        if (nextKey === lastRecentKey && recent.childElementCount === end - start) {
          if (focused) {
            recent.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(focused)}"]`)?.focus();
          }
          return;
        }
      }
      lastRecentKey = nextKey;
      recent.replaceChildren();
      if (cachedWsSource !== wsList || !cachedWsMap || !cachedWsPathMap) {
        cachedWsSource = wsList;
        cachedWsMap = workspaceLabels(wsList);
        cachedWsPathMap = new Map(wsList.map(ws => [ws.path.replace(/[\\/]+$/, ""), cachedWsMap!.get(ws.id)?.name ?? ws.name]));
      }
      const wsMap = cachedWsMap;
      const wsPathMap = cachedWsPathMap;
      for (let i = start; i < end; ++i) {
        const item = found[i]!;
        const id = item.sessionId;
        const title = conversationTitle(item.title, item.draftKind);
        const row = button(title, () => select(item));
        row.className = "rsi-btn rsi-search-result-row" + (id === activeId ? " is-active" : "");
        row.dataset.sessionId = id;
        row.title = item.cwd;
        const wsId = (item as SessionSummaryItem).workspaceId;
        const normCwd = item.cwd ? item.cwd.replace(/[\\/]+$/, "") : "";
        const wsHint = (wsId ? wsMap.get(wsId)?.name : undefined)
          || (normCwd ? wsPathMap.get(normCwd) : undefined)
          || (normCwd.endsWith("/default-workspace") || normCwd.endsWith("\\default-workspace") ? t("workspace.default") : "")
          || (normCwd ? normCwd.split(/[\\/]/).pop() || normCwd : "");
        if (wsHint) row.dataset.workspaceHint = wsHint;
        if (archived.checked && canRestore) {
          const line = doc.createElement("div");
          line.className = "rsi-archive-result";
          const restore = button(t("archive.restore"), async () => {
            const focused = doc.activeElement === restore;
            restore.disabled = true;
            try {
              await controller.archiveSession(id, "restore");
              if (element.isConnected && archived.checked && recent.contains(restore)) {
                filterRecent();
                if (focused && (doc.activeElement === doc.body || doc.activeElement === restore)) input.focus();
              }
            } catch (error) {
              if (element.isConnected && recent.contains(restore)) {
                restore.disabled = false;
                status.textContent = error instanceof Error ? error.message : String(error);
              }
            }
          });
          restore.setAttribute("aria-label", `${t("archive.restore")} · ${title}`);
          line.append(row, restore);
          recent.append(line);
        } else recent.append(row);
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
    async function searchTitles(after: object | null) {
      const signal = begin();
      if (!after && !archived.checked && !found.length) titleSkeleton.hidden = false;
      try {
        const matches = await controller.searchConversations(query, after, signal, archived.checked);
        if (!signal.aborted) titleSkeleton.hidden = true;
        if (signal.aborted || (!after && !matches.entries.length && !matches.next)) return;
        const previousCount = found.length;
        canRestore = matches.can_archive;
        if (matches.entries.length) {
          if (!positions) {
            positions = new Map();
            for (let i = 0; i < found.length; ++i) positions.set(found[i]!.sessionId, i);
          }
          for (const hit of matches.entries) {
            const item = searchRow(hit);
            titles.set(hit.session, item);
            const position = positions.get(hit.session) ?? found.length;
            positions.set(hit.session, position);
            found[position] = item;
          }
        }
        next = matches.next;
        if (after && previousCount === start + 32 && found.length > previousCount) start += 32;
        const focus = after && (doc.activeElement === doc.body || recent.contains(doc.activeElement));
        page(focus ? found[previousCount]?.sessionId : undefined);
        if (archived.checked && !found.length && !next) status.textContent = t("archive.empty");
        if (focus && found.length === previousCount) {
          (recent.querySelector<HTMLElement>('[data-action="more-conversations"]') ?? input).focus();
        }
      } catch (error) {
        if (signal.aborted) return;
        titleSkeleton.hidden = true;
        page();
        lastRecentKey = "";
        const notice = doc.createElement("p");
        notice.setAttribute("role", "status");
        notice.textContent = error instanceof Error ? error.message : String(error);
        recent.append(notice);
      }
    }
    page();
    if (!composing) {
      if (query) {
        titleTimer = window.setTimeout(() => void searchTitles(null), 250);
      } else if (archived.checked) void searchTitles(null);
    }
    if (submit.hidden !== archived.checked) submit.hidden = archived.checked;
    const submitDisabled = !query || archived.checked;
    if (submit.disabled !== submitDisabled) submit.disabled = submitDisabled;
    if (form.hasAttribute("aria-busy")) form.removeAttribute("aria-busy");
    if (results.childElementCount) clearResults();
    if (actions.childElementCount) actions.replaceChildren();
    if (status.textContent) status.textContent = "";
  }

  function failure(signal: AbortSignal, error: unknown) {
    if (!signal.aborted) status.textContent = error instanceof Error ? error.message : String(error);
  }

  async function readOriginal(match: Match, offset = 0) {
    const signal = begin();
    form.setAttribute("aria-busy", "true");
    actions.replaceChildren();
    try {
      const reply = await controller.mux.call<{ text: string; next_offset: number; has_more: boolean }>(
        api + "read/2/read", { operation: "read", scope: match.scope, hit: match.hit, offset }, signal,
      );
      if (signal.aborted) return;
      if (!offset) {
        clearResults();
        status.textContent = match.label;
      }
      const text = doc.createElement("div");
      text.className = "rsi-history-excerpt";
      mask(text, reply.text);
      results.append(text);
      if (reply.has_more) actions.append(button(t("history.read"), () => void readOriginal(match, reply.next_offset)));
    } catch (error) { failure(signal, error); }
    finally { if (!signal.aborted) form.removeAttribute("aria-busy"); }
  }

  type SearchPage = { operation: "discover_query"; after: string | null } | { operation: "query"; after: object };
  async function search(request: SearchPage = {operation: "discover_query", after: null}, rows?: Map<string, HTMLElement>) {
    const query = input.value.trim();
    if (!query || form.getAttribute("aria-busy")) return;
    recent.hidden = true;
    const signal = begin();
    form.setAttribute("aria-busy", "true");
    actions.replaceChildren();
    if (request.operation === "discover_query") {
      clearResults();
      scroll.scrollTop = 0;
    }
    status.textContent = t("history.loading");
    try {
      const endpoint = request.operation === "query" ? "query/2/read" : "discover_query/2/mutation";
      const page = await controller.mux.call<Matches | {kind: "stale"; reason: string}>(
        api + endpoint, {...request, scope: range, query}, signal,
      );
      if (signal.aborted) return;
      if (page.kind === "stale") {
        clearResults();
        status.textContent = page.reason;
        return;
      }
      const {progress, next} = page;
      let missing: Set<string> | undefined;
      for (const {scope: {conversation}} of page.matches) {
        if (conversation.kind === "native" && !titles.has(conversation.id) && !rows?.has(conversation.id)) {
          (missing ??= new Set()).add(conversation.id);
        }
      }
      if (missing) {
        // History can remain available when Navigation is offline.
        const entries = await readNavigationEntries(controller.mux, [...missing], signal).catch(() => []);
        if (signal.aborted) return;
        for (const entry of entries) {
          if (entry) titles.set(entry.session, searchRow(entry));
        }
      }
      for (const match of page.matches) {
        const {id, kind} = match.scope.conversation;
        let row = kind === "native" ? rows?.get(id) : undefined;
        if (!row) {
          row = doc.createElement("div");
          const label = kind === "native" ? titles.get(id) : undefined;
          const title = label ? conversationTitle(label.title, label.draftKind) : id;
          const open = button(title, kind === "native" ? () => select(label ?? id) : () => void readOriginal(match));
          open.title = match.label;
          if (kind === "native") {
            open.dataset.sessionId = id;
            (rows ??= new Map()).set(id, row);
          }
          row.append(open);
          results.append(row);
        }
        const excerpt = doc.createElement("p");
        mask(excerpt, match.hit.preview);
        row.append(excerpt);
      }
      const partial = !progress.discovery_complete || progress.pending_sources > 0 || progress.metadata_unavailable || progress.capacity_limited;
      status.textContent = partial ? t("history.partial") : results.childElementCount ? "" : t("history.none");
      if (next) actions.append(button(t("history.more"), () => void search({operation: "query", after: next}, rows)));
      if (partial) {
        const more = button(t("history.index"), () => void search({operation: "discover_query", after: progress.continuation}));
        more.dataset.action = "index-history";
        actions.append(more);
      }
    } catch (error) { failure(signal, error); }
    finally { if (!signal.aborted) form.removeAttribute("aria-busy"); }
  }
  input.addEventListener("input", event => filterRecent((event as InputEvent).isComposing));
  input.addEventListener("compositionend", () => filterRecent());
  archived.onchange = () => filterRecent();
  form.addEventListener("submit", event => { event.preventDefault(); if (!archived.checked) void search(); });
  filterRecent();
  function focus() {
    element.scrollIntoView({block:"nearest"});
    input.focus({preventScroll:true});
  }
  return { element, scroll, focus, dismiss: () => { cancel(); close(false); }, dispose() { cancel(); conceal(); } };
}
