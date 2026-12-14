import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import {
  MAXIMUM_MESSAGE_REFERENCES,
  type CommandRevisionWire,
  type DraftReference,
  type SessionCommandDescriptor,
  type SessionSkillDescriptor,
  type WorkbenchModelState,
} from "../../models/session-store.ts";
import type { WorkspacePathCandidate } from "../../models/workspace-files.ts";

export type TriggerKind = "/" | "@" | "$";

export interface DetectedTrigger {
  trigger: TriggerKind;
  query: string;
  quoted: boolean;
  start: number;
  end: number;
  leading: boolean;
}

export interface CommandClaim {
  id: string;
  name: string;
  description: string;
  inputHint: string;
  acceptsAttachments: boolean;
  revision: CommandRevisionWire | null;
}

export type TriggerOption =
  | {
      kind: "command";
      id: string;
      name: string;
      description: string;
      inputKind: "none" | "text";
      inputHint: string;
      acceptsAttachments: boolean;
      builtin?: "model" | "permission" | "compact" | "clear";
      revision: CommandRevisionWire | null;
    }
  | {
      kind: "file" | "dir";
      displayPath: string;
    }
  | {
      kind: "session";
      sessionId: string;
      title: string;
      cwd: string;
    }
  | {
      kind: "skill";
      name: string;
      description: string;
    };

/**
 * Pure trigger detector for `/`, `@` (including `@"path with spaces"`), and `$`.
 * Rejects URL slashes (`//`, `https:/`) and mid-word symbols.
 */
export function detectComposerTrigger(
  text: string,
  caret: number,
  options: { hasCommandClaim?: boolean } = {},
): DetectedTrigger | null {
  if (caret < 0 || caret > text.length) return null;
  const before = text.slice(0, caret);
  const after = text.slice(caret);

  // Quoted `@"path with spaces`
  const quotedAt = /(?:^|[\s([{])@"([^"\r\n]*)$/.exec(before);
  if (quotedAt) {
    const query = quotedAt[1] ?? "";
    const start = caret - query.length - 2;
    const afterQuote = /^[^"\r\n]*"?/.exec(after)?.[0] ?? "";
    return {
      trigger: "@",
      query,
      quoted: true,
      start,
      end: caret + afterQuote.length,
      leading: text.search(/\S/) === start,
    };
  }

  // Unquoted `/`, `@`, or `$` at start or after whitespace / opening punctuation.
  const match = /(?:^|[\s([{])([/@$])([^\s]*)$/.exec(before);
  if (!match) return null;
  const trigger = match[1] as TriggerKind;
  const query = match[2] ?? "";
  const start = caret - query.length - 1;

  if (trigger === "/" && (options.hasCommandClaim || query.startsWith("/"))) return null;

  const tail = /^\S*/.exec(after)?.[0] ?? "";
  return {
    trigger,
    query,
    quoted: false,
    start,
    end: caret + tail.length,
    leading: text.search(/\S/) === start,
  };
}

export interface RichComposerTokenSummary {
  files: string[];
  dirs: string[];
  skills: string[];
}

/**
 * Extracts inline `@file`, `@dir/`, and `$skill` tokens from composer text
 * for lightweight live pill display without heavyweight editor AST overhead.
 */
export function extractInlineTokens(text: string): RichComposerTokenSummary {
  const files: string[] = [];
  const dirs: string[] = [];
  const skills: string[] = [];
  const seenFiles = new Set<string>();
  const seenDirs = new Set<string>();
  const seenSkills = new Set<string>();

  const refRe = /(?:^|[\s([{])@(?:"([^"\r\n]+)"|([^\s)\]}]+))/g;
  for (const m of text.matchAll(refRe)) {
    const raw = (m[1] ?? m[2] ?? "").trim();
    if (!raw || raw.length < 2) continue;
    if (raw.endsWith("/")) {
      if (!seenDirs.has(raw)) {
        seenDirs.add(raw);
        dirs.push(raw);
      }
    } else if (raw.includes("/") || raw.includes(".")) {
      if (!seenFiles.has(raw)) {
        seenFiles.add(raw);
        files.push(raw);
      }
    }
  }

  const skillRe = /(?:^|[\s([{])\$([a-zA-Z0-9][a-zA-Z0-9_-]{0,63})(?=$|[\s.,;:!?)\]}])/g;
  for (const m of text.matchAll(skillRe)) {
    const name = m[1] ?? "";
    if (name && !seenSkills.has(name)) {
      seenSkills.add(name);
      skills.push(name);
    }
  }

  return { files, dirs, skills };
}

export interface RichComposerController {
  readonly tokenBar: HTMLDivElement;
  refresh(): Promise<void>;
  close(): void;
  keyDown(event: KeyboardEvent): boolean;
  getCommandClaim(): CommandClaim | null;
  clearCommandClaim(): void;
  syncTokens(): void;
  refreshLabels(): void;
  dispose(): void;
}

export interface RichComposerOptions {
  doc: Document;
  input: HTMLTextAreaElement;
  list: HTMLElement;
  lookupFiles: (query: string, signal: AbortSignal) => Promise<WorkspacePathCandidate[]>;
  getSessionDirectory: () => Pick<WorkbenchModelState, "sessions" | "activeSessionId">;
  lookupCommands: (signal: AbortSignal) => Promise<{ revision: CommandRevisionWire | null; commands: SessionCommandDescriptor[] }>;
  lookupSkills: (signal: AbortSignal) => Promise<SessionSkillDescriptor[]>;
  getStagedReferences: () => readonly DraftReference[];
  onCaptureSessionReference: (sessionId: string, label: string) => Promise<void>;
  onRemoveStagedReference: (ref: DraftReference) => void;
  canSelectPermission: () => boolean;
  onExecuteBuiltinCommand: (builtin: "model" | "permission" | "compact" | "clear") => void;
  onExecuteBareCommand: (cmd: SessionCommandDescriptor, revision: CommandRevisionWire | null) => void;
  onEdited: () => void;
}

export function createRichComposer(options: RichComposerOptions): RichComposerController {
  const { doc, input, list } = options;

  list.id = "rsi-file-suggestions";
  list.setAttribute("role", "listbox");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-controls", list.id);

  const tokenBar = doc.createElement("div");
  tokenBar.className = "rsi-composer-tokens";
  tokenBar.hidden = true;

  let pending: AbortController | undefined;
  let caretAtOpen = -1;
  let selectedIndex = 0;
  let activeTrigger: DetectedTrigger | null = null;
  const activeOptions: TriggerOption[] = [];
  const optionButtons: HTMLButtonElement[] = [];
  let commandClaim: CommandClaim | null = null;
  let dismissedHit: DetectedTrigger | null = null;

  function refreshLabels(): void {
    list.setAttribute("aria-label", t(activeTrigger && activeTrigger.trigger !== "@" ? "composer.triggerSuggestions" : "composer.fileSuggestions"));
    syncTokens();
  }

  function close(): void {
    pending?.abort();
    pending = undefined;
    caretAtOpen = -1;
    activeTrigger = null;
    activeOptions.length = 0;
    optionButtons.length = 0;
    if (!list.hidden) {
      list.hidden = true;
      list.replaceChildren();
    }
    input.removeAttribute("aria-activedescendant");
  }

  function highlight(index: number): void {
    if (index !== selectedIndex) optionButtons[selectedIndex]!.setAttribute("aria-selected", "false");
    selectedIndex = index;
    const btn = optionButtons[selectedIndex]!;
    btn.setAttribute("aria-selected", "true");
    input.setAttribute("aria-activedescendant", btn.id);
    btn.scrollIntoView({ block: "nearest" });
  }

  function formatMention(path: string, isDir: boolean, quoted = false, drill = false): string {
    const value = isDir && !path.endsWith("/") ? `${path}/` : path;
    if (!quoted && !/\s/.test(value)) return "@" + value;
    return '@"' + value + (drill ? "" : '"');
  }

  function removeTokenFromInput(tokenLiteral: string): void {
    const idx = input.value.indexOf(tokenLiteral);
    if (idx < 0) return;
    const before = input.value.slice(0, idx);
    const after = input.value.slice(idx + tokenLiteral.length);
    const next = (before.replace(/[ \t]+$/, "") + (before.trim() && after.trim() ? " " : "") + after.replace(/^[ \t]+/, "")).trimStart();
    input.value = next;
    options.onEdited();
    syncTokens();
  }

  function syncTokens(): void {
    tokenBar.replaceChildren();
    const stagedRefs = options.getStagedReferences();
    const inline = extractInlineTokens(input.value);

    // 1. Leading slash command claim pill
    if (commandClaim) {
      const pill = doc.createElement("span");
      pill.className = "rsi-token-pill rsi-token-command";
      pill.dataset.commandPill = commandClaim.name;
      const text = doc.createElement("span");
      text.textContent = `/${commandClaim.name}`;
      const remove = doc.createElement("button");
      remove.type = "button";
      remove.className = "rsi-token-remove";
      remove.setAttribute("aria-label", t("composer.removeToken", { label: `/${commandClaim.name}` }));
      remove.append(icon(doc, "close"));
      remove.addEventListener("click", () => {
        commandClaim = null;
        syncTokens();
        options.onEdited();
        input.focus();
      });
      pill.append(text, remove);
      tokenBar.append(pill);
    }

    if (stagedRefs.length > MAXIMUM_MESSAGE_REFERENCES) {
      const hint = doc.createElement("span");
      hint.setAttribute("role", "status");
      hint.textContent = t("composer.referenceLimit", {limit: MAXIMUM_MESSAGE_REFERENCES});
      tokenBar.append(hint);
    }
    for (const ref of stagedRefs) {
      const pill = doc.createElement("span");
      pill.className = "rsi-token-pill rsi-token-session";
      pill.dataset.referencePill = "session";
      pill.dataset.sessionRefId = ref.sourceSessionId;
      const text = doc.createElement("span");
      text.textContent = "@" + ref.label + (ref.pending ? " · " + t("composer.referencePending") : "");
      const remove = doc.createElement("button");
      remove.type = "button";
      remove.className = "rsi-token-remove";
      remove.setAttribute("aria-label", t("composer.removeToken", { label: `@${ref.label}` }));
      remove.append(icon(doc, "close"));
      remove.addEventListener("click", () => options.onRemoveStagedReference(ref));
      pill.append(text, remove);
      tokenBar.append(pill);
    }

    // 3. Inline @dir and @file pills
    for (const dirPath of inline.dirs) {
      const literal = formatMention(dirPath, true);
      const pill = doc.createElement("span");
      pill.className = "rsi-token-pill rsi-token-dir";
      pill.dataset.referencePill = "dir";
      const text = doc.createElement("span");
      text.textContent = `@${dirPath}`;
      const remove = doc.createElement("button");
      remove.type = "button";
      remove.className = "rsi-token-remove";
      remove.setAttribute("aria-label", t("composer.removeToken", { label: `@${dirPath}` }));
      remove.append(icon(doc, "close"));
      remove.addEventListener("click", () => removeTokenFromInput(literal));
      pill.append(text, remove);
      tokenBar.append(pill);
    }

    for (const filePath of inline.files) {
      const literal = formatMention(filePath, false);
      const pill = doc.createElement("span");
      pill.className = "rsi-token-pill rsi-token-file";
      pill.dataset.referencePill = "file";
      const text = doc.createElement("span");
      text.textContent = `@${filePath}`;
      const remove = doc.createElement("button");
      remove.type = "button";
      remove.className = "rsi-token-remove";
      remove.setAttribute("aria-label", t("composer.removeToken", { label: `@${filePath}` }));
      remove.append(icon(doc, "close"));
      remove.addEventListener("click", () => removeTokenFromInput(literal));
      pill.append(text, remove);
      tokenBar.append(pill);
    }

    // 4. Inline $skill pills
    for (const skillName of inline.skills) {
      const pill = doc.createElement("span");
      pill.className = "rsi-token-pill rsi-token-skill";
      pill.dataset.skillPill = skillName;
      const text = doc.createElement("span");
      text.textContent = `$${skillName}`;
      const remove = doc.createElement("button");
      remove.type = "button";
      remove.className = "rsi-token-remove";
      remove.setAttribute("aria-label", t("composer.removeToken", { label: `$${skillName}` }));
      remove.append(icon(doc, "close"));
      remove.addEventListener("click", () => removeTokenFromInput(`$${skillName}`));
      pill.append(text, remove);
      tokenBar.append(pill);
    }

    tokenBar.hidden = tokenBar.childElementCount === 0;
  }

  function replaceRange(replacement: string, trigger: DetectedTrigger): void {
    input.setRangeText(replacement, trigger.start, trigger.end, "end");
  }

  function pickOption(option: TriggerOption, mode: "pick" | "drill"): void {
    const trigger = activeTrigger;
    if (!trigger) return;
    dismissedHit = null;

    if (option.kind === "file" || option.kind === "dir") {
      const drilling = mode === "drill";
      const text = formatMention(option.displayPath, option.kind === "dir", trigger.quoted, drilling);
      const trailing = !drilling && trigger.end === input.value.length ? " " : "";
      replaceRange(text + trailing, trigger);
      options.onEdited();
      input.focus();
      if (drilling) void refresh();
      else {
        close();
        syncTokens();
      }
      return;
    }

    if (option.kind === "session") {
      replaceRange("", trigger);
      close();
      options.onEdited();
      void options.onCaptureSessionReference(option.sessionId, option.title);
      input.focus();
      return;
    }

    if (option.kind === "skill") {
      const trailing = trigger.end === input.value.length ? " " : "";
      replaceRange(`$${option.name}${trailing}`, trigger);
      close();
      options.onEdited();
      syncTokens();
      input.focus();
      return;
    }

    if (option.kind !== "command") return;
    if (option.builtin === "permission" && !options.canSelectPermission()) {
      close();
      return;
    }
    // Slash command
    replaceRange("", trigger);
    close();
    if (option.builtin) {
      options.onEdited();
      options.onExecuteBuiltinCommand(option.builtin);
      return;
    }
    if (option.inputKind === "text") {
      commandClaim = {
        id: option.id,
        name: option.name,
        description: option.description,
        inputHint: option.inputHint,
        acceptsAttachments: option.acceptsAttachments,
        revision: option.revision,
      };
      syncTokens();
      options.onEdited();
      input.focus();
      return;
    }
    options.onEdited();
    options.onExecuteBareCommand(
      {
        id: option.id,
        name: option.name,
        description: option.description,
        draftSafe: true,
        inputKind: "none",
        inputHint: "",
        acceptsAttachments: option.acceptsAttachments,
      },
      option.revision,
    );
  }

  function renderBreadcrumb(query: string): void {
    const slashIdx = query.lastIndexOf("/");
    if (slashIdx < 0) return;
    const prefix = query.slice(0, slashIdx);
    const segments = prefix.split("/").filter(Boolean);
    if (!segments.length) return;
    const nav = doc.createElement("nav");
    nav.className = "rsi-trigger-breadcrumb";
    nav.setAttribute("aria-label", t("composer.folderNav"));
    const rootSpan = doc.createElement("span");
    rootSpan.textContent = t("composer.folderRoot");
    nav.append(rootSpan);
    for (const seg of segments) {
      const sep = doc.createElement("span");
      sep.className = "rsi-trigger-breadcrumb-sep";
      sep.setAttribute("aria-hidden", "true");
      sep.textContent = "/";
      const item = doc.createElement("span");
      item.textContent = seg;
      nav.append(sep, item);
    }
    list.append(nav);
  }

  function appendSectionHeader(label: string): void {
    const heading = doc.createElement("div");
    heading.className = "rsi-trigger-section";
    heading.setAttribute("aria-hidden", "true");
    heading.textContent = label;
    list.append(heading);
  }

  function appendOptionButton(option: TriggerOption, index: number): void {
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.tabIndex = -1;
    btn.id = `${list.id}-${index}`;
    btn.className = "rsi-autocomplete-item";
    btn.setAttribute("role", "option");
    btn.setAttribute("aria-selected", "false");
    btn.dataset.triggerKind = option.kind;

    const main = doc.createElement("span");
    main.className = "rsi-trigger-item-main";
    const meta = doc.createElement("span");
    meta.className = "rsi-trigger-item-meta";

    if (option.kind === "file" || option.kind === "dir") {
      main.textContent = `@${option.displayPath}${option.kind === "dir" && !option.displayPath.endsWith("/") ? "/" : ""}`;
      if (option.kind === "dir") {
        btn.title = t("composer.drillHint");
      }
    } else if (option.kind === "session") {
      main.textContent = `@${option.title}`;
      meta.textContent = option.cwd;
    } else if (option.kind === "skill") {
      main.textContent = `$${option.name}`;
      meta.textContent = option.description;
    } else if (option.kind === "command") {
      main.textContent = `/${option.name}`;
      meta.textContent = option.description;
    }

    btn.append(main);
    if (meta.textContent) btn.append(meta);
    btn.addEventListener("mousedown", event => event.preventDefault());
    btn.addEventListener("click", () => pickOption(option, "pick"));
    list.append(btn);
    optionButtons.push(btn);
  }

  async function refresh(): Promise<void> {
    close();
    syncTokens();
    if (input.selectionStart !== input.selectionEnd) return;
    const pos = input.selectionStart;
    const detected = detectComposerTrigger(input.value, pos, {
      hasCommandClaim: commandClaim !== null,
    });
    if (!detected) {
      dismissedHit = null;
      return;
    }
    if (
      dismissedHit
      && dismissedHit.trigger === detected.trigger
      && dismissedHit.query === detected.query
      && dismissedHit.start === detected.start
      && dismissedHit.quoted === detected.quoted
    ) {
      return;
    }
    dismissedHit = null;

    const request = new AbortController();
    pending = request;
    caretAtOpen = pos;
    activeTrigger = detected;
    let fileCount = 0;
    if (detected.trigger === "@") {
      const files = await options.lookupFiles(detected.query, request.signal);
      if (request.signal.aborted) return;
      for (const item of files) {
        activeOptions.push({kind: item.kind === "directory" ? "dir" : "file", displayPath: item.display_path});
      }
      fileCount = activeOptions.length;
      const references = options.getStagedReferences();
      if (!detected.quoted && references.length < MAXIMUM_MESSAGE_REFERENCES) {
        const lowerQuery = detected.query.toLowerCase();
        const { sessions, activeSessionId } = options.getSessionDirectory();
        for (const item of sessions) {
          if (item.sessionId === activeSessionId || item.archived || item.blank || item.draftKind) continue;
          if (references.some(ref => ref.sourceSessionId === item.sessionId)) continue;
          if (lowerQuery && !item.title?.toLowerCase().includes(lowerQuery)) continue;
          activeOptions.push({kind: "session", sessionId: item.sessionId, title: item.title ?? item.sessionId, cwd: item.cwd});
          if (activeOptions.length === fileCount + 6) break;
        }
      }
    } else if (detected.trigger === "/") {
      const hostResult = await options.lookupCommands(request.signal);
      if (request.signal.aborted) return;
      const lowerQuery = detected.query.toLowerCase();
      const seen = new Set<string>();
      for (const cmd of hostResult.commands) {
        const permission = cmd.id === "rsi.permission.select";
        if (permission && !options.canSelectPermission()) continue;
        if (cmd.inputKind === "text" && !detected.leading) continue;
        const name = cmd.name.toLowerCase();
        const description = permission ? t("composer.command.permission") : cmd.description;
        if (lowerQuery && !name.includes(lowerQuery) && !description.toLowerCase().includes(lowerQuery)) continue;
        seen.add(name);
        activeOptions.push({
          kind: "command",
          id: cmd.id,
          name: cmd.name,
          description,
          builtin: permission ? "permission" : undefined,
          inputKind: cmd.inputKind,
          inputHint: cmd.inputHint,
          acceptsAttachments: cmd.acceptsAttachments,
          revision: hostResult.revision,
        });
      }
      for (const name of ["model", "compact", "clear"] as const) {
        if (seen.has(name)) continue;
        const description = t("composer.command." + name);
        if (lowerQuery && !name.includes(lowerQuery) && !description.toLowerCase().includes(lowerQuery)) continue;
        activeOptions.push({
          kind: "command", name, description, builtin: name, id: "builtin-" + name,
          inputKind: "none", inputHint: "", acceptsAttachments: false, revision: null,
        });
      }
    } else {
      const skills = await options.lookupSkills(request.signal);
      if (request.signal.aborted) return;
      const lowerQuery = detected.query.toLowerCase();
      for (const sk of skills) {
        if (lowerQuery && !sk.name.toLowerCase().includes(lowerQuery) && !sk.description.toLowerCase().includes(lowerQuery)) {
          continue;
        }
        activeOptions.push({
          kind: "skill",
          name: sk.name,
          description: sk.description,
        });
      }
    }

    pending = undefined;
    if (!activeOptions.length) {
      close();
      return;
    }

    selectedIndex = 0;
    const sessions = detected.trigger === "@" && activeOptions.length > fileCount;
    list.setAttribute("aria-label", t(detected.trigger === "@" && !sessions ? "composer.fileSuggestions" : "composer.triggerSuggestions"));
    if (detected.trigger === "@") {
      renderBreadcrumb(detected.query);
      if (fileCount && sessions) appendSectionHeader(t("composer.section.files"));
    } else {
      appendSectionHeader(t(detected.trigger === "/" ? "composer.section.commands" : "composer.section.skills"));
    }
    activeOptions.forEach((item, index) => {
      if (sessions && index === fileCount) appendSectionHeader(t("composer.section.sessions"));
      appendOptionButton(item, index);
    });

    list.hidden = false;
    highlight(0);
  }

  const onSelectionChange = () => {
    if (caretAtOpen >= 0 && (input.selectionStart !== caretAtOpen || input.selectionEnd !== caretAtOpen)) {
      close();
    }
  };
  input.addEventListener("selectionchange", onSelectionChange);
  input.addEventListener("blur", close);

  function keyDown(event: KeyboardEvent): boolean {
    if (event.isComposing || event.keyCode === 229) return false;
    if (event.target !== input || event.altKey || event.ctrlKey || event.metaKey) return false;

    if (event.key === "Backspace" && commandClaim && input.value === "" && input.selectionStart === 0) {
      commandClaim = null;
      syncTokens();
      options.onEdited();
      event.preventDefault();
      return true;
    }

    if (event.key === "Escape" && (pending || !list.hidden)) {
      dismissedHit = activeTrigger;
      close();
      event.preventDefault();
      return true;
    }

    if (list.hidden || event.shiftKey || !optionButtons.length) return false;

    switch (event.key) {
      case "Tab":
      case "Enter": {
        const option = activeOptions[selectedIndex]!;
        pickOption(option, event.key === "Tab" && option.kind === "dir" ? "drill" : "pick");
        event.preventDefault();
        return true;
      }
      case "ArrowDown":
      case "ArrowUp": {
        const count = optionButtons.length;
        highlight((selectedIndex + (event.key === "ArrowDown" ? 1 : count - 1)) % count);
        event.preventDefault();
        return true;
      }
      default:
        return false;
    }
  }

  return {
    tokenBar,
    refresh,
    close,
    keyDown,
    getCommandClaim: () => commandClaim,
    clearCommandClaim() {
      commandClaim = null;
      syncTokens();
    },
    syncTokens,
    refreshLabels,
    dispose() {
      close();
      input.removeEventListener("selectionchange", onSelectionChange);
      input.removeEventListener("blur", close);
      tokenBar.remove();
    },
  };
}
