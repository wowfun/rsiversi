import { t } from "../kernel/i18n.ts";
import { HISTORY_API } from "../kernel/wire-contracts.ts";
import type { ConversationLabel, SessionSummaryItem, WorkbenchController } from "../models/session-store.ts";
import { createUserText } from "../features/secret-mask/user-message.ts";
import { conversationTitle, matchesTitle, searchRow, workspaceLabels } from "../models/navigation.ts";
import { icon } from "../primitives/icon.ts";

interface Coverage {
  discovery_complete: boolean;
  pending_sources: number;
  metadata_unavailable: boolean;
  capacity_limited: boolean;
  continuation: string | null;
}
interface Highlight { start: number; end: number }
interface Match {
  label: string;
  scope: { workspace: unknown; conversation: { kind: "native" | "external"; id: string } };
  hit: { preview: string };
  highlights: Highlight[];
}
type MatchLabels = Record<string, { title: string | null; archived: boolean }>;
type SearchFrame =
  | { type: "matches"; matches: Match[]; labels: MatchLabels }
  | { type: "done"; progress: Coverage; next: object | null }
  | { type: "stale"; reason: string };

function mark(host: HTMLElement, text: string, ranges: readonly Highlight[], offset = 0) {
  let cursor = 0;
  for (const range of ranges) {
    const start = Math.max(cursor, range.start - offset);
    const end = Math.min(text.length, range.end - offset);
    if (end <= start) continue;
    for (const word of text.slice(start, end).matchAll(/\S+/gu)) {
      const at = start + word.index;
      if (cursor < at) host.append(text.slice(cursor, at));
      const match = host.ownerDocument.createElement("mark");
      match.textContent = word[0];
      host.append(match);
      cursor = at + word[0].length;
    }
  }
  if (cursor < text.length) host.append(text.slice(cursor));
}

function markTitle(button: HTMLButtonElement, title: string, query: string) {
  const start = query ? title.toLowerCase().indexOf(query) : -1;
  if (start < 0) {
    button.textContent = title;
    return;
  }
  const label = button.ownerDocument.createElement("span");
  mark(label, title, [{ start, end: start + query.length }]);
  button.replaceChildren(label);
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
  const archiveFilter = doc.createElement("label");
  const archived = doc.createElement("input");
  archived.type = "checkbox";
  archiveFilter.append(archived, doc.createTextNode(t("archive.show")));
  const controlsBar = doc.createElement("div");
  controlsBar.className = "rsi-history-controls";
  controlsBar.append(archiveFilter);
  const scroll = doc.createElement("div");
  scroll.className = "rsi-history-results";
  const recent = doc.createElement("div");
  recent.dataset.history = "recent";
  const titleSkeleton = doc.createElement("div");
  titleSkeleton.className = "rsi-history-title-skeleton";
  titleSkeleton.setAttribute("role", "status");
  titleSkeleton.setAttribute("aria-label", t("history.loading"));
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
  scroll.append(recent, results, titleSkeleton, status, actions);
  form.append(field, scroll, controlsBar);
  element.append(form);
  const {render:mask, conceal} = createUserText();
  function clearResults() {
    conceal();
    results.replaceChildren();
  }
  const range = { kind: "accessible_host" };
  const api = `/api/v2/${HISTORY_API}/history/`;
  type Row = ConversationLabel & {cwd: string};
  function indexSessions(sessions: SessionSummaryItem[]) {
    return sessions.map(item => {
      const {sessionId, title, draftKind, cwd} = item;
      return {item, title:conversationTitle(title, draftKind).toLowerCase(), path:cwd.toLowerCase(), id:sessionId.toLowerCase()};
    });
  }
  let sessions = controller.store.getSnapshot().sessions;
  let index: ReturnType<typeof indexSessions> | undefined;
  let cachedWsSource: readonly unknown[] | undefined;
  let cachedWsMap: ReturnType<typeof workspaceLabels> | undefined;
  let cachedWsPathMap: Map<string, string> | undefined;
  let titleTimer: number | undefined;
  let searchingTitles = false;
  let pending: AbortController | undefined;
  let stopStream: (() => void) | undefined;
  let trigger: (() => void) | undefined;
  const rows = new Map<string, { row: HTMLElement; activate: () => void }>();
  const recentRows = new Map<string, HTMLButtonElement>();
  let currentQuery = "";

  function select(item: ConversationLabel | string) {
    cancel();
    close(true);
    void controller.selectSession(item);
  }

  function cancel() {
    window.clearTimeout(titleTimer);
    titleTimer = undefined;
    trigger = undefined;
    searchingTitles = false;
    titleSkeleton.hidden = true;
    pending?.abort();
    pending = undefined;
    stopStream?.();
    stopStream = undefined;
  }

  function requestSignal() {
    return (pending ??= new AbortController()).signal;
  }

  function settleResults() {
    if (searchingTitles || form.hasAttribute("aria-busy")) return;
    titleSkeleton.hidden = true;
    if (!status.textContent && !recent.childElementCount && !results.childElementCount) {
      status.textContent = t(archived.checked ? "archive.empty" : "history.none");
    }
  }

  function filterRecent(mode: "typing" | "composing" | "submit" = "typing") {
    scroll.scrollTop = 0;
    cancel();
    currentQuery = input.value.trim();
    const query = currentQuery.toLowerCase();
    rows.clear();
    const nextPlaceholder = t(archived.checked ? "archive.query" : "nav.searchPlaceholder");
    if (input.placeholder !== nextPlaceholder) {
      input.placeholder = nextPlaceholder;
      input.setAttribute("aria-label", nextPlaceholder);
    }
    const currentSessions = controller.store.getSnapshot().sessions;
    if (sessions !== currentSessions) {
      sessions = currentSessions;
      index = undefined;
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
      recentRows.clear();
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
        const row = button("", () => select(item));
        markTitle(row, title, query);
        recentRows.set(id, row);
        row.hidden = rows.has(id);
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
      const signal = requestSignal();
      searchingTitles = true;
      if (!after && archived.checked) titleSkeleton.hidden = false;
      try {
        const matches = await controller.searchConversations(query, after, signal, archived.checked);
        if (signal.aborted || (!archived.checked && !after && !matches.entries.length && !matches.next)) return;
        const previousCount = found.length;
        canRestore = matches.can_archive;
        if (matches.entries.length) {
          if (!positions) {
            positions = new Map();
            for (let i = 0; i < found.length; ++i) positions.set(found[i]!.sessionId, i);
          }
          for (const hit of matches.entries) {
            const item = searchRow(hit);
            const position = positions.get(hit.session) ?? found.length;
            positions.set(hit.session, position);
            found[position] = item;
          }
        }
        next = matches.next;
        if (after && previousCount === start + 32 && found.length > previousCount) start += 32;
        const focus = after && (doc.activeElement === doc.body || recent.contains(doc.activeElement));
        page(focus ? found[previousCount]?.sessionId : undefined);
        if (focus && found.length === previousCount) {
          (recent.querySelector<HTMLElement>('[data-action="more-conversations"]') ?? input).focus();
        }
      } catch (error) {
        if (signal.aborted) return;
        page();
        const notice = doc.createElement("p");
        notice.setAttribute("role", "status");
        notice.textContent = error instanceof Error ? error.message : String(error);
        recent.append(notice);
      } finally {
        if (!signal.aborted) {
          searchingTitles = false;
          settleResults();
        }
      }
    }
    page();
    if (form.hasAttribute("aria-busy")) form.removeAttribute("aria-busy");
    if (results.childElementCount) clearResults();
    if (actions.childElementCount) actions.replaceChildren();
    if (status.textContent) status.textContent = "";
    if (mode === "composing") return;
    if (!query) {
      if (archived.checked) void searchTitles(null);
      return;
    }
    titleSkeleton.hidden = false;
    trigger = () => {
      window.clearTimeout(titleTimer);
      titleTimer = undefined;
      trigger = undefined;
      void searchTitles(null);
      if (!archived.checked) search();
    };
    if (mode === "submit") trigger();
    else titleTimer = window.setTimeout(trigger, 150);
  }

  function failure(signal: AbortSignal, error: unknown) {
    if (!signal.aborted) status.textContent = error instanceof Error ? error.message : String(error);
  }

  async function readOriginal(match: Match, offset = 0) {
    cancel();
    recent.hidden = true;
    const signal = requestSignal();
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

  function search(page?: {after: object} | {continuation: string | null}) {
    const query = currentQuery;
    if (!query || form.hasAttribute("aria-busy")) return;
    const after = page && "after" in page ? page.after : null;
    const continuation = page && "continuation" in page ? page.continuation : null;
    const signal = requestSignal();
    if (page) {
      if (!after) {
        scroll.scrollTop = 0;
        clearResults();
        for (const candidate of recentRows.values()) candidate.hidden = false;
        rows.clear();
      }
      actions.replaceChildren();
      titleSkeleton.hidden = false;
      status.textContent = "";
    }
    form.setAttribute("aria-busy", "true");
    let complete = false;
    function finish() {
      complete = true;
      form.removeAttribute("aria-busy");
      settleResults();
    }
    function fail(error: unknown) {
      if (signal.aborted || complete) return;
      rows.clear();
      clearResults();
      failure(signal, error);
      finish();
    }
    function add(match: Match, labels: MatchLabels) {
      const {id, kind} = match.scope.conversation;
      let result = kind === "native" ? rows.get(id) : undefined;
      if (!result) {
        const row = doc.createElement("div");
        let label: ConversationLabel | undefined;
        if (kind === "native") {
          const current = Object.hasOwn(labels, id) ? labels[id] : undefined;
          label = current ? {sessionId:id, title:current.title, archived:current.archived}
            : sessions.find(item => item.sessionId === id);
        }
        const activate = kind === "native" ? () => select(label ?? id) : () => void readOriginal(match);
        const open = button(id, activate);
        open.title = match.label;
        result = {row, activate};
        if (kind === "native") {
          open.dataset.sessionId = id;
          rows.set(id, result);
          if (id === controller.store.getSnapshot().activeSessionId) row.className = "is-active";
          if (label) markTitle(open, conversationTitle(label.title, label.draftKind), query.toLowerCase());
          const candidate = recentRows.get(id);
          if (candidate && candidate !== doc.activeElement) candidate.hidden = true;
        }
        row.append(open);
        results.append(row);
      }
      const {row, activate} = result;
      const excerpt = doc.createElement("p");
      mask(excerpt, match.hit.preview, undefined, (host, kind, part, offset) => {
        if (kind === "text") mark(host, part, match.highlights, offset);
        return undefined;
      });
      excerpt.addEventListener("click", event => {
        if ((event.target as Element).closest("button") || doc.getSelection()?.isCollapsed === false) return;
        activate();
      });
      if (row.children.length < 2) {
        row.append(excerpt);
      } else {
        let more = row.querySelector("details");
        if (!more) {
          more = doc.createElement("details");
          const summary = doc.createElement("summary");
          summary.title = t("history.excerpts");
          summary.setAttribute("aria-label", summary.title);
          more.append(summary);
          row.append(more);
        }
        more.append(excerpt);
        more.children[0]!.textContent = "+" + (more.children.length - 1);
      }
    }
    try {
      stopStream = controller.mux.subscribe<SearchFrame>(api + "search-stream/2/stream", {scope: range, query, after, continuation}, {
        onItem(frame) {
          if (signal.aborted || complete) return;
          if (frame.type === "matches") {
            for (const match of frame.matches) add(match, frame.labels);
            return;
          }
          if (frame.type === "stale") {
            fail(frame.reason);
            return;
          }
          const {progress, next} = frame;
          const partial = !progress.discovery_complete || progress.pending_sources > 0 || progress.metadata_unavailable || progress.capacity_limited;
          if (next) actions.append(button(t("history.more"), () => search({after:next})));
          if (partial) {
            status.textContent = t("history.partial");
            const more = button(t("history.index"), () => search({continuation:progress.continuation}));
            more.dataset.action = "index-history";
            actions.append(more);
          }
          finish();
        },
        onError: fail,
        onEnd: () => fail(t("history.partial")),
      });
    } catch (error) { fail(error); }
  }
  input.addEventListener("input", event => {
    const { isComposing, inputType, data } = event as InputEvent;
    if (isComposing) return filterRecent("composing");
    if (!recent.hidden && currentQuery === input.value.trim()) return;
    const committed = event.isTrusted && (inputType === "insertFromPaste" || inputType === "insertFromDrop"
      || (inputType === "insertText" && data === input.value && /^../u.test(data)));
    filterRecent(committed ? "submit" : "typing");
  });
  input.addEventListener("compositionend", () => filterRecent());
  archived.onchange = () => filterRecent();
  form.addEventListener("submit", event => {
    event.preventDefault();
    if (recent.hidden || currentQuery !== input.value.trim()) filterRecent("submit");
    else trigger?.();
  });
  filterRecent();
  function focus() {
    element.scrollIntoView({block:"nearest"});
    input.focus({preventScroll:true});
  }
  return { element, scroll, focus, dismiss: () => { cancel(); close(false); }, dispose() { cancel(); conceal(); } };
}
