import type { createWorkspaceBrowser } from "./workspace-browser.ts";
import { t } from "../kernel/i18n.ts";
import { HISTORY_API } from "../kernel/wire-contracts.ts";
import { sessionWorkspaceIds, type ConversationLabel, type SessionSummaryItem, type WorkbenchController, type WorkspaceItem } from "../models/session-store.ts";
import { createUserText } from "../features/secret-mask/user-message.ts";
import { conversationTitle, matchesTitle, navigationRow } from "../models/navigation.ts";
import { icon } from "../primitives/icon.ts";
import { pathLeaf } from "../primitives/path-label.ts";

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

function mark(host: HTMLElement | DocumentFragment, text: string, ranges: readonly Highlight[], offset = 0) {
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

function titleHighlights(title: string, terms: readonly string[]) {
  const text = title.toLowerCase();
  let original: Highlight[] | undefined;
  if (text.length !== title.length) {
    // A hit in any part of a lowercase expansion marks the whole character.
    original = [];
    let start = 0;
    for (const ch of title) {
      const span = { start, end: start + ch.length };
      for (let i = ch.toLowerCase().length; i; i--) original.push(span);
      start = span.end;
    }
  }
  let ranges: Highlight[] | undefined;
  for (const term of terms) {
    let run: Highlight | undefined;
    for (let at = text.indexOf(term); at >= 0; at = text.indexOf(term, at + 1)) {
      const start = original ? original[at]!.start : at;
      const end = original ? original[at + term.length - 1]!.end : at + term.length;
      if (run && start <= run.end) run.end = end;
      else {
        run = { start, end };
        (ranges ??= []).push(run);
      }
    }
  }
  if (ranges && terms.length > 1) {
    ranges.sort((a, b) => a.start - b.start);
    let index = 0;
    for (let i = 1; i < ranges.length; ++i) {
      const range = ranges[i]!;
      const last = ranges[index]!;
      if (range.start <= last.end) last.end = Math.max(last.end, range.end);
      else ranges[++index] = range;
    }
    ranges.length = index + 1;
  }
  return ranges;
}

function maskedTitle(button: HTMLButtonElement) {
  return button.getAttribute("aria-label") ?? button.textContent;
}

function markTitle(button: HTMLButtonElement, name: string, terms: readonly string[] | null) {
  const marker = /^\s*(#{1,6}|[>+*-])\s+(?=\S)/u.exec(name);
  const title = marker && !terms?.some(term => marker[1]!.includes(term)) ? name.slice(marker[0].length) : name;
  if (title !== name) button.setAttribute("aria-label", name);
  else button.removeAttribute("aria-label");
  const ranges = terms && titleHighlights(title, terms);
  if (!ranges) {
    button.textContent = title;
    return;
  }
  const label = button.ownerDocument.createDocumentFragment();
  mark(label, title, ranges);
  button.replaceChildren(label);
}

/** Leave one short line of context before the strongest phrase in a two-line excerpt. */
function excerptOffset(text: string, ranges: readonly Highlight[]) {
  const lead = 16;
  if (!ranges.length || ranges[ranges.length - 1]!.start <= lead) return 0;
  let anchor = 0, best = 0, start = 0, length = 0, end = 0;
  for (const span of ranges) {
    if (!length || span.start - end > 3 || /[\p{L}\p{N}\p{M}_]/u.test(text.slice(end, span.start))) {
      start = span.start;
      length = 0;
    }
    length += span.end - span.start;
    if (length > best) {
      best = length;
      anchor = start;
    }
    end = span.end;
  }
  if (anchor <= lead) return 0;
  const offset = anchor - lead;
  const unit = text.charCodeAt(offset);
  return unit >= 0xdc00 && unit <= 0xdfff ? offset - 1 : offset;
}

export function createHistorySearch(
  doc: Document,
  controller: WorkbenchController,
  close: (selected: boolean) => void,
  directory: Pick<ReturnType<typeof createWorkspaceBrowser>, "getViewOptions" | "setViewOptions" | "labels">,
) {
  const element = doc.createElement("search");
  element.className = "rsi-history-search";
  element.setAttribute("aria-label", t("history.title"));
  function button(text: string, action: () => void) {
    const el = doc.createElement("button");
    el.className = "rsi-btn";
    el.type = "button";
    el.textContent = text;
    el.onclick = action;
    return el;
  }
  const form = doc.createElement("form");
  const field = doc.createElement("div");
  field.className = "rsi-search-field";
  const input = doc.createElement("input");
  input.type = "text";
  input.setAttribute("role", "searchbox");
  input.enterKeyHint = "search";
  input.placeholder = t("history.title");
  input.setAttribute("aria-label", input.placeholder);
  input.spellcheck = false;
  input.autocomplete = "off";
  function fieldButton(name: "back" | "close", action: () => void) {
    const control = button("", action);
    control.className = "rsi-btn-ghost";
    control.title = t(name === "back" ? "history.back" : "history.close");
    control.setAttribute("aria-label", control.title);
    control.append(icon(doc, name));
    return control;
  }
  const dismiss = fieldButton("close", () => { cancel(); close(false); });
  dismiss.dataset.action = "close-search";
  const magnifier = icon(doc, "search");
  field.append(magnifier, input, dismiss);
  const scope = doc.createElement("select");
  scope.className = "rsi-history-controls";
  scope.dataset.action = "history-archive-filter";
  scope.setAttribute("aria-label", t("nav.filterBy.label"));
  for (const [mode, label] of [
    ["default", "nav.filter.hideArchived"],
    ["show", "nav.filter.showArchived"],
    ["only", "nav.filter.onlyArchived"],
  ] as const) {
    const option = doc.createElement("option");
    option.value = mode;
    option.textContent = t(label);
    scope.append(option);
  }
  let { archivedFilter } = directory.getViewOptions();
  scope.value = archivedFilter;
  const scroll = doc.createElement("div");
  scroll.className = "rsi-history-results";
  scroll.addEventListener("focusin", event => {
    const target = event.target as HTMLElement;
    // Reveal through both scrollers, without moving a pressed control out from under the pointer.
    if (!target.matches(":active")) target.scrollIntoView({block:"nearest"});
  });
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
  form.append(field, scroll, scope);
  element.append(form);
  const {render:mask, conceal} = createUserText();
  function clearExcerpts() {
    // A title row may own the only revealed text, leaving the messages container empty.
    conceal();
    if (results.childElementCount) results.replaceChildren();
  }
  const range = { kind: "accessible_host" };
  const api = `/api/v2/${HISTORY_API}/history/`;
  function indexSessions(sessions: SessionSummaryItem[]) {
    return sessions.map(item => {
      const {sessionId, title, draftKind, cwd} = item;
      return {item, title:conversationTitle(title, draftKind).toLowerCase(), path:cwd.toLowerCase(), id:sessionId.toLowerCase()};
    });
  }
  const privateRemote = (item: SessionSummaryItem) =>
    item.draftKind === "local" && item.workspaceCoordinates?.location.kind === "ssh";
  let sourceSessions: SessionSummaryItem[] = [];
  let sessions = sourceSessions;
  let hasRemoteDrafts = false;
  let publication = controller.directorySnapshot;
  let composing = false;
  let index: ReturnType<typeof indexSessions> | undefined;
  let workspaces: WorkspaceItem[] | null = null;
  let workspaceId: ReturnType<typeof sessionWorkspaceIds>;
  let workspaceNames: ReturnType<typeof directory.labels>;
  let refreshWorkspaceHints: () => void;
  let titleTimer: number | undefined;
  let searchingTitles = false;
  let searchingMessages = false;
  let pending: AbortController | undefined;
  let stopStream: (() => void) | undefined;
  let trigger: (() => void) | undefined;
  // The stream labels each Session once. Remember excluded groups across later frames.
  type Group = { row: HTMLElement; append?: ReturnType<typeof additionalMatches> };
  const rows = new Map<string, Group | null>();
  let canRestore = false;
  const recentRows = new Map<string, HTMLButtonElement>();
  let currentQuery = "";
  let activeId: string | null;

  function identify(open: HTMLButtonElement, id: string) {
    open.dataset.sessionId = id;
    if (id === activeId) open.setAttribute("aria-current", "page");
  }

  function sessionButton(id: string) {
    return recentRows.get(id) ?? rows.get(id)?.row.firstElementChild;
  }

  function clearTitles() {
    recentRows.clear();
    if (recent.childElementCount) recent.replaceChildren();
  }

  function clearResults() {
    clearExcerpts();
    clearTitles();
    rows.clear();
  }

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
    searchingMessages = false;
    titleSkeleton.hidden = true;
    form.removeAttribute("aria-busy");
    pending?.abort();
    pending = undefined;
    stopStream?.();
    stopStream = undefined;
  }

  function requestSignal() {
    return (pending ??= new AbortController()).signal;
  }

  function loading() {
    if (!titleSkeleton.hidden) return;
    form.setAttribute("aria-busy", "true");
    titleSkeleton.hidden = false;
  }

  function settleResults() {
    if (searchingTitles || searchingMessages) return;
    form.removeAttribute("aria-busy");
    titleSkeleton.hidden = true;
    if (!status.textContent && !recent.childElementCount && !results.childElementCount) {
      status.textContent = t(archivedFilter === "only" ? "archive.empty" : "history.none");
    }
  }

  function updateArchive(open: HTMLButtonElement, id: string, archived?: boolean) {
    const previous = open.nextElementSibling;
    const name = archived && canRestore ? `${t("nav.unarchive")} · ${maskedTitle(open)}` : "";
    if (previous?.classList.contains("rsi-history-archived")) {
      if (archived && canRestore === (previous.tagName === "BUTTON")) {
        if (canRestore && previous.getAttribute("aria-label") !== name) previous.setAttribute("aria-label", name);
        return;
      }
      if (doc.activeElement === previous) open.focus();
      previous.remove();
    }
    if (!archived) return;
    if (!canRestore) {
      const label = doc.createElement("span");
      label.className = "rsi-history-archived";
      label.textContent = t("archive.show");
      open.after(label);
      return;
    }
    const restore = button(t("nav.unarchive"), async () => {
      const focused = doc.activeElement === restore;
      restore.disabled = true;
      try {
        await controller.archiveSession(id, "restore");
        if (element.isConnected && scroll.contains(restore)) {
          filterRecent("submit");
          if (focused && (doc.activeElement === doc.body || doc.activeElement === restore)) input.focus();
        }
      } catch (error) {
        if (element.isConnected && scroll.contains(restore)) {
          restore.disabled = false;
          failure(error);
        }
      }
    });
    restore.dataset.action = "restore-archived";
    restore.className = "rsi-btn-ghost rsi-history-archived";
    restore.setAttribute("aria-label", name);
    open.after(restore);
  }

  function renderExcerpt(text: string, highlights: Highlight[], title?: string) {
    const excerpt = doc.createElement("p");
    mask(excerpt, text, undefined, (host, kind, part, offset, source) => {
      if (kind !== "text") return;
      // Keep the complete masked preview whenever the scanner found a credential.
      const whole = part.length === source.length;
      const skip = whole ? excerptOffset(part, highlights) : 0;
      if (whole && !skip && part === title) excerpt.hidden = true;
      if (skip) host.append("…");
      mark(host, part.slice(skip), highlights, offset + skip);
      return undefined;
    });
    return excerpt;
  }

  function additionalMatches(row: HTMLElement) {
    const first = row.querySelector("p")!;
    const details = doc.createElement("details");
    const summary = doc.createElement("summary");
    summary.title = t("history.excerpts");
    details.append(summary);
    row.append(details);
    let pending: [string, Highlight[]][] | undefined;
    details.addEventListener("toggle", () => {
      if (!details.open) return;
      if (pending) {
        for (const [text, spans] of pending) details.append(renderExcerpt(text, spans));
        pending = undefined;
      }
      row.scrollIntoView({block:"nearest"});
    });
    return ({hit, highlights}: Match, lastInGroup: boolean) => {
      if (first.hidden && first.textContent !== hit.preview) {
        // Keep the original hit first when a later page supplies distinct context.
        first.hidden = false;
        row.insertBefore(renderExcerpt(hit.preview, highlights), first);
        details.insertBefore(first, details.children[1] ?? null);
      } else if (details.open && !pending) {
        details.append(renderExcerpt(hit.preview, highlights));
      } else {
        // Opening queues a toggle event. Preserve arrival order until it runs.
        (pending ??= []).push([hit.preview, highlights]);
      }
      if (!lastInGroup) return;
      const count = details.childElementCount - 1 + (pending?.length ?? 0);
      summary.textContent = "+" + count;
      summary.setAttribute("aria-label", summary.title + " · " + count);
    };
  }

  function useWorkspaces(source: WorkspaceItem[], labels = directory.labels(source)) {
    workspaceNames = labels;
    if (workspaces === source) return false;
    workspaces = source;
    workspaceId = sessionWorkspaceIds(source);
    return true;
  }

  function updateWorkspaceHint(row: HTMLButtonElement, item: SessionSummaryItem) {
    const location = item.workspaceCoordinates?.location;
    const id = workspaceId(item);
    let hint = id && workspaceNames.get(id)?.name;
    if (!hint && item.cwd) {
      hint = pathLeaf(item.cwd.replace(/[\\/]+$/, "")) || item.cwd;
      if (location?.kind === "ssh") hint += " · " + t("sessionPanel.targetSsh", {target:location.target});
    }
    if (!hint) row.removeAttribute("aria-description");
    else if (row.getAttribute("aria-description") !== hint) row.setAttribute("aria-description", hint);
  }

  function filterRecent(mode: "typing" | "composing" | "commit" | "submit" = "typing") {
    scroll.scrollTop = 0;
    cancel();
    composing = mode === "composing";
    publication = controller.directorySnapshot;
    currentQuery = input.value.trim();
    const query = currentQuery.toLowerCase();
    const words = query.match(/[^"\s]+/gu);
    const terms = words && words.length > 1 ? [...new Set(words)] : words;
    clearResults();
    const snapshot = controller.store.getSnapshot();
    activeId = snapshot.activeSessionId;
    canRestore = snapshot.canArchive;
    const foldersChanged = useWorkspaces(snapshot.workspaces);
    if (sourceSessions !== snapshot.sessions || (hasRemoteDrafts && foldersChanged)) {
      sourceSessions = snapshot.sessions;
      hasRemoteDrafts = sourceSessions.some(privateRemote);
      sessions = hasRemoteDrafts ? sourceSessions.filter(item =>
        !privateRemote(item) || item.workspaceId && workspaceNames.has(item.workspaceId)) : sourceSessions;
      index = undefined;
    }
    let found: SessionSummaryItem[] = [];
    if (sessions.length && archivedFilter !== "only") {
      if (query) {
        index ??= indexSessions(sessions);
        let matching: Set<string> | undefined;
        for (const [id, label] of workspaceNames) {
          if (label.name.toLowerCase().includes(query)) (matching ??= new Set()).add(id);
        }
        for (const row of index) {
          if (matchesTitle(row.title, query) || row.path.includes(query) || row.id.includes(query)) found.push(row.item);
          else if (matching) {
            const id = workspaceId(row.item);
            if (id && matching.has(id)) found.push(row.item);
          }
        }
      } else found = sessions;
    }
    if (recent.hidden) {
      field.firstElementChild!.remove();
      field.prepend(magnifier);
      recent.hidden = false;
    }
    let positions: Map<string, number> | undefined;
    let start = 0;
    let next: object | null = null;
    const archived = archivedFilter === "show" ? null : archivedFilter === "only";
    const merging = mode !== "composing" && (!!query || archivedFilter !== "default");
    function updateTitle(row: HTMLButtonElement, item: SessionSummaryItem, prior?: SessionSummaryItem) {
      if (!prior || prior.title !== item.title || prior.draftKind !== item.draftKind) {
        markTitle(row, conversationTitle(item.title, item.draftKind), terms);
      }
      if (!prior || prior.cwd !== item.cwd) {
        const location = item.workspaceCoordinates?.location;
        row.title = location?.kind === "ssh" ? location.target + ":" + item.cwd : item.cwd;
      }
      if (!prior || prior.workspaceId !== item.workspaceId || !item.workspaceId || prior.cwd !== item.cwd) {
        updateWorkspaceHint(row, item);
      }
    }
    refreshWorkspaceHints = () => {
      const end = Math.min(start + 32, found.length);
      for (let i = start; i < end; i++) {
        const item = found[i]!;
        const row = recentRows.get(item.sessionId);
        if (row) updateWorkspaceHint(row, item);
      }
    };
    function page(focusFrom?: number, offset = focusFrom ?? start) {
      let target: HTMLButtonElement | undefined;
      if (offset !== start) {
        for (const group of recent.children) {
          if ((group as HTMLElement).dataset.history === "messages") results.append(group.firstElementChild!);
        }
        clearTitles();
        start = offset;
      }
      const end = Math.min(start + 32, found.length);
      let position = 0;
      for (let i = start; i < end; ++i) {
        const item = found[i]!;
        const id = item.sessionId;
        const message = rows.get(id);
        if (message === null) continue;
        if (message) {
          if (message.row.parentElement !== results) position++;
          continue;
        }
        if (!position && scroll.firstElementChild !== recent) scroll.insertBefore(recent, results);
        let row = recentRows.get(id);
        if (!row) {
          const before = recent.children[position] ?? null;
          // Saved pages replace records by identity in the same slot and only append new rows.
          row = button("", () => select(found[i]!));
          row.className = "rsi-btn rsi-search-result-row";
          identify(row, id);
          updateTitle(row, item);
          recentRows.set(id, row);
          if (merging || item.archived) {
            // Leave room for a late excerpt or restore control. Moving a button cancels a held click.
            const group = doc.createElement("div");
            const card = doc.createElement("div");
            card.append(row);
            group.append(card);
            recent.insertBefore(group, before);
          } else recent.insertBefore(row, before);
        }
        position++;
        updateArchive(row, id, item.archived);
        if (focusFrom !== undefined && i >= focusFrom) target ??= row;
      }
      while (recent.childElementCount > position) recent.lastElementChild!.remove();
      // A cursor without a title must not displace an already visible message.
      if (!position && scroll.firstElementChild === recent) scroll.insertBefore(recent, titleSkeleton);
      const back = start ? button(t("workspace.back"), () => page(start - 32)) : null;
      if (back) recent.append(back);
      if (found.length > start + 32 || next) {
        const more = button(t("history.moreTitles"), () => {
          if (found.length > start + 32) page(start + 32);
          else { more.disabled = true; void searchTitles(next, more); }
        });
        more.disabled = searchingTitles && found.length <= start + 32;
        more.dataset.action = "more-conversations";
        recent.append(more);
        target ??= more;
      }
      if (focusFrom !== undefined) (target ?? back ?? input).focus();
    }
    async function searchTitles(after: object | null, more?: HTMLButtonElement) {
      const signal = requestSignal();
      searchingTitles = true;
      loading();
      let matches;
      let notice;
      try {
        matches = await controller.searchConversations(query, after, signal, archived);
      } catch (error) {
        if (signal.aborted) return;
        notice = doc.createElement("p");
        notice.setAttribute("role", "status");
        failure(error, notice);
      }
      if (signal.aborted) return;
      searchingTitles = false;
      const previousCount = found.length;
      if (matches) {
        if (canRestore !== matches.can_archive) {
          canRestore = matches.can_archive;
          for (const badge of scroll.querySelectorAll(".rsi-history-archived")) {
            const open = badge.parentElement!.firstElementChild as HTMLButtonElement;
            updateArchive(open, open.dataset.sessionId!, true);
          }
        }
        if (!after && !matches.entries.length && !matches.next) return settleResults();
        if (matches.entries.length) {
          if (!positions) {
            // An empty query initially borrows the active directory. Only the search owns these edits.
            if (found === sessions) found = sessions.slice();
            positions = new Map();
            for (let i = 0; i < found.length; ++i) positions.set(found[i]!.sessionId, i);
          }
          for (const hit of matches.entries) {
            const item = navigationRow(hit);
            const position = positions.get(hit.session);
            if (position === undefined) {
              positions.set(hit.session, found.length);
              found.push(item);
            } else {
              const visible = recentRows.get(hit.session);
              if (visible) updateTitle(visible, item, found[position]);
              found[position] = item;
            }
          }
        }
        next = matches.next;
      }
      const focus = more && (doc.activeElement === more || doc.activeElement === doc.body);
      const advance = after && previousCount === start + 32 && found.length > previousCount
        && (focus || !recent.contains(doc.activeElement));
      page(focus ? previousCount : undefined, advance ? previousCount : start);
      if (notice) recent.append(notice);
      settleResults();
    }
    page();
    if (actions.childElementCount) actions.replaceChildren();
    if (status.textContent) status.textContent = "";
    if (mode === "composing") return;
    if (!query) {
      if (archivedFilter !== "default") void searchTitles(null);
      return;
    }
    loading();
    trigger = () => {
      window.clearTimeout(titleTimer);
      titleTimer = undefined;
      trigger = undefined;
      void searchTitles(null);
      search(terms, page);
    };
    if (mode === "submit" || (mode === "commit" && !found.length)) trigger();
    else titleTimer = window.setTimeout(trigger, 150);
  }

  function failure(error: unknown, target = status) {
    target.textContent = error instanceof Error ? error.message : String(error);
  }

  function readOriginal(match: Match) {
    cancel();
    clearResults();
    actions.replaceChildren();
    scroll.scrollTop = 0;
    recent.hidden = true;
    const back = fieldButton("back", () => { filterRecent("submit"); focus(); });
    magnifier.remove();
    field.prepend(back);
    back.focus();

    const signal = requestSignal();
    const original = doc.createElement("article");
    original.className = "rsi-history-excerpt";
    results.append(original);
    const more = button("", read);
    let offset = 0;
    async function read() {
      form.setAttribute("aria-busy", "true");
      status.textContent = t("files.loading");
      more.setAttribute("aria-disabled", "true");
      more.onclick = null;
      try {
        const reply = await controller.mux.call<{ text: string; next_offset: number; has_more: boolean }>(
          api + "read/2/read", { operation: "read", scope: match.scope, hit: match.hit, offset }, signal,
        );
        if (signal.aborted) return;
        const part = doc.createElement("span");
        mask(part, reply.text);
        original.append(part);
        if (doc.activeElement === more) {
          part.tabIndex = -1;
          part.focus({preventScroll:true});
        }
        status.textContent = match.label;
        offset = reply.next_offset;
        if (!reply.has_more) {
          more.remove();
          return;
        }
        more.textContent = t("history.read");
      } catch (error) {
        if (signal.aborted) return;
        failure(error);
        more.textContent = t("feedback.retry");
      } finally {
        if (!signal.aborted) form.removeAttribute("aria-busy");
      }
      more.removeAttribute("aria-disabled");
      more.onclick = read;
      if (!more.parentElement) actions.append(more);
    }
    void read();
  }

  function search(terms: readonly string[] | null, refreshTitles: () => void, page?: {after: object} | {continuation: string | null}) {
    const query = currentQuery;
    if (!query || searchingMessages) return;
    searchingMessages = true;
    const after = page && "after" in page ? page.after : null;
    const continuation = page && "continuation" in page ? page.continuation : null;
    const signal = requestSignal();
    function discardMatches() {
      if (!rows.size) return clearExcerpts();
      clearResults();
      refreshTitles();
    }
    if (page) {
      if (!after) {
        scroll.scrollTop = 0;
        discardMatches();
      }
      actions.replaceChildren();
      loading();
      status.textContent = "";
    }
    let complete = false;
    function finish() {
      complete = true;
      searchingMessages = false;
      settleResults();
    }
    function fail(error: unknown) {
      if (signal.aborted || complete) return;
      discardMatches();
      failure(error);
      finish();
    }
    function add(match: Match, labels: MatchLabels, next?: Match) {
      const {id, kind} = match.scope.conversation;
      const existing = kind === "native" ? rows.get(id) : undefined;
      if (existing === null) return;
      if (existing) {
        existing.append ??= additionalMatches(existing.row);
        const following = next?.scope.conversation;
        existing.append(match, following?.kind !== "native" || following.id !== id);
        return;
      }
      let row: HTMLElement;
      let title: string | undefined;
      let label: ConversationLabel | undefined;
      if (kind === "native") {
        const current = Object.hasOwn(labels, id) ? labels[id] : undefined;
        label = current ? {sessionId:id, title:current.title, archived:current.archived}
          : sessions.find(item => item.sessionId === id);
      }
      const candidate = kind === "native" ? recentRows.get(id) : undefined;
      if (archivedFilter !== "show" && Boolean(label?.archived) !== (archivedFilter === "only")) {
        if (kind === "native") rows.set(id, null);
        if (candidate) {
          const focused = doc.activeElement === candidate;
          candidate.parentElement!.parentElement!.remove();
          recentRows.delete(id);
          refreshTitles();
          if (focused) input.focus();
        }
        return;
      }
      const activate = kind === "native" ? () => select(label ?? id) : () => readOriginal(match);
      const open = candidate ?? button(id, activate);
      if (candidate) {
        recentRows.delete(id);
        row = open.parentElement!;
        row.parentElement!.dataset.history = "messages";
        open.className = "rsi-btn";
        open.onclick = activate;
        open.removeAttribute("aria-description");
      } else {
        row = doc.createElement("div");
        row.append(open);
        results.append(row);
      }
      open.title = match.label;
      // Identify the control before a credential toggle replaces its own icon.
      row.addEventListener("click", event => {
        if ((event.target as Element).closest("button, summary") || doc.getSelection()?.isCollapsed === false) return;
        activate();
      }, true);
      if (kind === "native") {
        if (!candidate) identify(open, id);
        rows.set(id, {row});
        if (label) {
          title = conversationTitle(label.title, label.draftKind);
          if (!candidate || maskedTitle(open) !== title) markTitle(open, title, terms);
          updateArchive(open, id, label.archived);
        }
      }
      row.append(renderExcerpt(match.hit.preview, match.highlights, title));
    }
    try {
      stopStream = controller.mux.subscribe<SearchFrame>(api + "search-stream/2/stream", {scope: range, query, after, continuation}, {
        onItem(frame) {
          if (signal.aborted || complete) return;
          if (frame.type === "matches") {
            const {matches, labels} = frame;
            for (let i = 0; i < matches.length; ++i) add(matches[i]!, labels, matches[i + 1]);
            return;
          }
          if (frame.type === "stale") {
            fail(frame.reason);
            return;
          }
          const {progress, next} = frame;
          const partial = !progress.discovery_complete || progress.pending_sources > 0 || progress.metadata_unavailable || progress.capacity_limited;
          if (next) actions.append(button(t("history.more"), () => search(terms, refreshTitles, {after:next})));
          if (partial) {
            status.textContent = t("history.partial");
            const more = button(t("history.index"), () => search(terms, refreshTitles, {continuation:progress.continuation}));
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
    filterRecent(committed ? "commit" : "typing");
  });
  input.addEventListener("compositionend", () => filterRecent());
  scope.onchange = () => {
    archivedFilter = scope.value === "only" || scope.value === "show" ? scope.value : "default";
    directory.setViewOptions({ archivedFilter });
    filterRecent("submit");
  };
  form.addEventListener("submit", event => {
    event.preventDefault();
    if (recent.hidden || currentQuery !== input.value.trim()) filterRecent("submit");
    else trigger?.();
  });
  filterRecent();
  function focus() {
    field.scrollIntoView({block:"nearest"});
    input.focus({preventScroll:true});
  }
  function syncDirectory() {
    const next = controller.directorySnapshot;
    if (!next || publication === next) {
      const {activeSessionId, workspaces:source} = controller.store.getSnapshot();
      if (activeId !== activeSessionId) {
        if (activeId) sessionButton(activeId)?.removeAttribute("aria-current");
        activeId = activeSessionId;
        if (activeId) sessionButton(activeId)?.setAttribute("aria-current", "page");
      }
      if (source === workspaces) return;
      const names = directory.labels(source);
      if (!hasRemoteDrafts || !sourceSessions.some(item => privateRemote(item) && item.workspaceId &&
          names.has(item.workspaceId) !== workspaceNames.has(item.workspaceId))) {
        useWorkspaces(source, names);
        refreshWorkspaceHints();
        return;
      }
    }
    const restoreFocus = scroll.contains(doc.activeElement);
    filterRecent(composing ? "composing" : "typing");
    if (restoreFocus) input.focus({preventScroll:true});
  }
  return { element, scroll, focus, syncDirectory, dismiss: () => { cancel(); close(false); }, dispose() { cancel(); conceal(); } };
}
