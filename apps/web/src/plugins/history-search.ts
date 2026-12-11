import { t } from "../kernel/i18n.ts";
import type { ConversationLabel, SessionSummaryItem, WorkbenchController } from "../models/session-store.ts";
import { createUserMessageRenderer } from "../features/secret-mask/user-message.ts";
import { conversationTitle } from "../models/navigation.ts";
import { findSidebarControl } from "./workspace-browser.ts";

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
  const opener = doc.activeElement instanceof HTMLElement ? doc.activeElement : null;
  const sidebar = opener?.closest<HTMLElement>("#rsi-navigation");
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
  const archiveFilter = doc.createElement("label");
  const archived = doc.createElement("input");
  archived.type = "checkbox";
  archiveFilter.append(archived, doc.createTextNode(t("archive.show")));
  const recent = doc.createElement("div");
  recent.dataset.history = "recent";
  const status = doc.createElement("p");
  status.setAttribute("role", "status");
  const results = doc.createElement("div");
  results.dataset.history = "messages";
  const actions = doc.createElement("footer");
  dialog.append(header, form, archiveFilter, recent, status, results, actions);
  root.append(dialog);
  const mask = createUserMessageRenderer();
  const range = { kind: "accessible_host" };
  const api = "/api/v2/rsi-history-api/5/history/";
  const titles = new Map<string, ConversationLabel>();
  function indexSessions(sessions: SessionSummaryItem[]) {
    return sessions.map(session => {
      const {sessionId, title, draftKind, cwd} = session;
      const label = conversationTitle(title, draftKind);
      titles.set(sessionId, session);
      return {sessionId, title:label, cwd,
        foldedTitle:label.toLowerCase(), foldedPath:cwd.toLowerCase(), foldedId:sessionId.toLowerCase()};
    });
  }
  let sessions = controller.store.getSnapshot().sessions;
  let index = indexSessions(sessions);
  let revision = 0;
  let titleTimer: number | undefined;
  let pendingTitles: AbortController | undefined;
  let coverage: Promise<{ progress: Coverage }> | undefined;
  function current(id: number) { return id === revision && dialog.open; }

  function select(id: string) {
    dialog.close();
    void controller.selectSession(titles.get(id) ?? id);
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
    input.placeholder = t(archived.checked ? "archive.query" : "history.query");
    input.setAttribute("aria-label", input.placeholder);
    const currentSessions = controller.store.getSnapshot().sessions;
    if (sessions !== currentSessions) {
      sessions = currentSessions;
      index = indexSessions(sessions);
    }
    const found: {sessionId: string; title: string; cwd: string}[] = archived.checked ? [] : query
      ? index.filter(row => matchesTitle(row.foldedTitle, query) || row.foldedPath.includes(query) || row.foldedId.includes(query))
      : index;
    let positions: Map<string, number> | undefined;
    let start = 0;
    let next: object | null = null;
    let canRestore = false;
    function page(focusRow?: string) {
      const focused = focusRow ?? (recent.contains(doc.activeElement) ? (doc.activeElement as HTMLElement).dataset.sessionId : undefined);
      recent.replaceChildren();
      const end = Math.min(start + 32, found.length);
      for (let i = start; i < end; ++i) {
        const item = found[i]!;
        const id = item.sessionId;
        const row = button(item.title, () => select(id));
        row.dataset.sessionId = id;
        row.title = item.cwd;
        if (archived.checked && canRestore) {
          const line = doc.createElement("div");
          line.className = "rsi-archive-result";
          const restore = button(t("archive.restore"), async () => {
            const focused = doc.activeElement === restore;
            restore.disabled = true;
            try {
              await controller.archiveSession(id, "restore");
              if (dialog.open && archived.checked && recent.contains(restore)) {
                filterRecent();
                if (focused && (doc.activeElement === doc.body || doc.activeElement === restore)) input.focus();
              }
            } catch (error) {
              if (dialog.open && recent.contains(restore)) {
                restore.disabled = false;
                status.textContent = error instanceof Error ? error.message : String(error);
              }
            }
          });
          restore.setAttribute("aria-label", `${t("archive.restore")} · ${item.title}`);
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
      const request = new AbortController();
      pendingTitles = request;
      try {
        const matches = await controller.searchConversations(query, after, request.signal, archived.checked);
        if (request.signal.aborted || !dialog.open) return;
        const previousCount = found.length;
        canRestore = matches.can_archive;
        if (matches.entries.length) {
          if (!positions) {
            positions = new Map();
            for (let i = 0; i < found.length; ++i) positions.set(found[i]!.sessionId, i);
          }
          for (const hit of matches.entries) {
            const draftKind = hit.blank ? "shared" : undefined;
            const title = conversationTitle(hit.metadata.title, draftKind);
            titles.set(hit.session, {sessionId:hit.session, title:hit.metadata.title, draftKind, archived: hit.metadata.archived});
            const position = positions.get(hit.session) ?? found.length;
            positions.set(hit.session, position);
            found[position] = {sessionId: hit.session, title, cwd: hit.working_directory ?? hit.path};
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
    if (!composing) {
      if (query) titleTimer = window.setTimeout(() => void searchTitles(null), 250);
      else if (archived.checked) void searchTitles(null);
    }
    submit.hidden = archived.checked;
    submit.disabled = !query || archived.checked;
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
        let nextAfter = coverage ? (await coverage).progress.continuation : null;
        if (!current(id)) return;
        for (let step = 0; step < 32; step += 1) {
          const stepPromise = controller.mux.call<{ progress: Coverage }>(api + "discover/2/mutation", {
            operation: "discover", scope: range, after: nextAfter,
          }).catch(error => { coverage = undefined; throw error; });
          coverage = stepPromise;
          const stepResult = await stepPromise;
          if (!current(id)) return;
          const p = stepResult.progress;
          if (!p.continuation || (p.discovery_complete && p.pending_sources === 0) || p.capacity_limited) {
            break;
          }
          nextAfter = p.continuation;
        }
      }
      const { progress } = await coverage!;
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
        const label = titles.get(identity.id);
        const title = label ? conversationTitle(label.title, label.draftKind) : identity.id;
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
  archived.onchange = () => filterRecent();
  form.addEventListener("submit", event => { event.preventDefault(); if (!archived.checked) void search(); });
  dialog.addEventListener("close", () => {
    cancelTitles();
    dialog.remove();
    const restore = opener && root.contains(opener) ? opener : sidebar && findSidebarControl(sidebar, opener);
    (restore ?? root.querySelector<HTMLElement>('[data-action="search-history"]'))?.focus();
  }, { once: true });
  filterRecent();
  dialog.showModal();
}
