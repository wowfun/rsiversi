import { t } from "../../kernel/i18n.ts";
import { icon } from "../../primitives/icon.ts";
import { workspacePathHex } from "../files/file-path.ts";
import {
  canReference, MAXIMUM_MESSAGE_REFERENCES,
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

type Builtin = "feedback" | "file" | "model" | "permission" | "compact" | "clear";
type ActiveTrigger = DetectedTrigger & { launched?: true };

function sameTrigger(a: DetectedTrigger, b: DetectedTrigger) {
  return a.trigger === b.trigger && a.query === b.query && a.quoted === b.quoted &&
    a.start === b.start && a.end === b.end && a.leading === b.leading;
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
      builtin?: Builtin;
      revision: CommandRevisionWire | null;
    }
  | {
      kind: "file" | "dir";
      displayPath: string;
      mention: string;
    }
  | {
      kind: "session";
      sessionId: string;
      title: string;
      cwd: string;
    }
  | {
      kind: "skill";
      replacement:string;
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

  const at = before.includes("@");
  if (!at && !before.includes("/") && !before.includes("$")) return null;
  if (at && before.includes('"')) {
    const quote = before.lastIndexOf('"');
    const start = quote - 1;
    if (before[start] === "@" && (start === 0 || /[\s([{]/.test(before[start - 1]!))) {
      const query = before.slice(quote + 1);
      if (!/[\r\n]/.test(query)) return {
        trigger: "@", query, quoted: true, start,
        end: text[caret] === '"' ? caret + 1 : caret,
        leading: text.search(/\S/) === start,
      };
    }
  }

  // Skip ordinary word and line prefixes. Consume each candidate once,
  // including when tabs or other whitespace separate the remaining words.
  const token = /(?<=^|[\s([{])([/@$])(\S*)/g;
  if (before.includes(" ")) token.lastIndex = before.lastIndexOf(" ");
  if (before.includes("\n", token.lastIndex)) token.lastIndex = before.lastIndexOf("\n");
  let match;
  do {
    match = token.exec(before);
    if (!match) return null;
  } while (token.lastIndex < caret);
  const trigger = match[1] as TriggerKind;
  const query = match[2]!;
  const start = caret - query.length - 1;
  if (trigger === "@" && query.includes('"')) return null;
  if (trigger === "/" && (options.hasCommandClaim || query.startsWith("/"))) return null;

  const tail = trigger === "@" ? "" : /^\S*/.exec(text.slice(caret))?.[0] ?? "";
  return {
    trigger,
    query,
    quoted: false,
    start,
    end: caret + tail.length,
    leading: text.search(/\S/) === start,
  };
}

const pathPunctuation = /[.,;:!?，。；：！？]/u;

function isUnquotedPath(path: string): boolean {
  return path.includes(".") || path.includes("/");
}

/** A native path in the active cwd can use the same spelling as a tree selection. */
export function mentionPath(path:string, cwd?:string):string {
  if (!cwd) return path;
  if (cwd.includes("\\") || /^[A-Za-z]:/.test(cwd)) {
    path = path.replaceAll("\\","/");
    cwd = cwd.replaceAll("\\","/");
  }
  const base = cwd.endsWith("/") ? cwd.slice(0,-1) : cwd;
  if (path === base) return ".";
  return path.startsWith(base+"/") ? path.slice(base.length+1) : path;
}

export function formatMention(path: string, quoted = false): string | undefined {
  if (/[\u0000-\u001f\u007f-\u009f"]/u.test(path)) return;
  if (quoted || !isUnquotedPath(path) || /[\s)\]}]/u.test(path) || pathPunctuation.test(path.at(-1)!)) {
    return '@"' + path + '"';
  }
  return "@" + path;
}

function* inlineMentions(text: string) {
  if (!text.includes("@") && !text.includes("$")) return;
  const seen = new Set<string>();
  const pattern = /(?:^|[\s([{])(@(?:"([^"\r\n]*)"|[^\s")\]}]+)|\$[a-zA-Z0-9][\w-]{0,63}(?=$|[\s.,;:!?)\]}，。；：！？]))/gu;
  for (const match of text.matchAll(pattern)) {
    const literal = match[1]!;
    const quoted = match[2];
    let label = literal;
    if (quoted !== undefined) {
      if (!quoted) continue;
      label = "@" + quoted;
    } else if (literal.startsWith("@")) {
      let end = literal.length;
      while (pathPunctuation.test(literal[end - 1]!)) end--;
      label = literal.slice(0, end);
      if (!isUnquotedPath(label)) continue;
    }
    if (seen.has(label)) continue;
    seen.add(label);
    const start = match.index + match[0].length - literal.length;
    yield {label, start, end:start + label.length + (quoted === undefined ? 0 : 2)};
  }
}

export interface RichComposerController {
  readonly tokenBar: HTMLDivElement;
  isActive(): boolean;
  refresh(text?: string): Promise<void>;
  close(): void;
  keyDown(event: KeyboardEvent): boolean;
  getCommandClaim(): CommandClaim | null;
  clearCommandClaim(): void;
  syncTokens(value?: string): void;
  refreshLabels(): void;
  dispose(): void;
}

export interface RichComposerOptions {
  doc: Document;
  input: HTMLTextAreaElement;
  list: HTMLElement;
  launcher: HTMLButtonElement;
  viewport: HTMLElement;
  lookupFiles: (query: string, signal: AbortSignal) => Promise<WorkspacePathCandidate[]>;
  getSessionDirectory: () => Pick<WorkbenchModelState, "sessions" | "activeSessionId" | "activeWorkspace">;
  lookupCommands: (signal: AbortSignal) => Promise<{ revision: CommandRevisionWire | null; commands: SessionCommandDescriptor[] }>;
  lookupSkills: (signal: AbortSignal) => Promise<SessionSkillDescriptor[]>;
  getStagedReferences: () => readonly DraftReference[];
  onCaptureSessionReference: (sessionId: string, label: string) => Promise<void>;
  onRemoveStagedReference: (ref: DraftReference) => void;
  canOpenPicker: (name: "permission" | "model") => boolean;
  onExecuteBuiltinCommand: (builtin: Builtin) => void;
  onExecuteBareCommand: (cmd: SessionCommandDescriptor, revision: CommandRevisionWire | null) => void;
  onEdited: () => void;
}

export function createRichComposer(options: RichComposerOptions): RichComposerController {
  const { doc, input, launcher, viewport, list: menu } = options;
  const results = doc.createElement("div");
  results.className = "rsi-trigger-results";
  const list = doc.createElement("div");
  list.className = "rsi-trigger-options";
  results.append(list);
  menu.hidden = true;
  menu.append(results);
  list.id = "rsi-file-suggestions";
  list.setAttribute("role", "listbox");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-controls", list.id);
  launcher.setAttribute("aria-haspopup", "listbox");
  launcher.setAttribute("aria-controls", list.id);
  launcher.setAttribute("aria-expanded", "false");
  launcher.onmousedown = event => event.preventDefault();
  launcher.onclick = toggleCommands;

  const tokenBar = doc.createElement("div");
  tokenBar.className = "rsi-composer-tokens";
  tokenBar.hidden = true;

  let pending: AbortController | undefined;
  let commands: ReturnType<RichComposerOptions["lookupCommands"]> | undefined;
  let skills: ReturnType<RichComposerOptions["lookupSkills"]> | undefined;
  let caretAtOpen = -1;
  let selectedIndex = 0;
  let activeTrigger: ActiveTrigger | null = null;
  const activeOptions: TriggerOption[] = [];
  const optionButtons: HTMLButtonElement[] = [];
  let commandClaim: CommandClaim | null = null;
  let dismissedHit: DetectedTrigger | null = null;

  function refreshLabels(): void {
    list.setAttribute("aria-label", t(activeTrigger && activeTrigger.trigger !== "@" ? "composer.triggerSuggestions" : "composer.fileSuggestions"));
    tokenBar.replaceChildren();
    syncTokens();
  }

  let bounds: ResizeObserver | undefined;
  function fitMenu() {
    const space = menu.getBoundingClientRect().bottom - viewport.getBoundingClientRect().top;
    menu.style.maxHeight = Math.min(400, Math.max(0, space - 4)) + "px";
  }

  function openMenu() {
    menu.hidden = false;
    bounds ??= new doc.defaultView!.ResizeObserver(fitMenu);
    bounds.observe(viewport);
    bounds.observe(input);
    viewport.addEventListener("scroll", fitMenu);
    input.addEventListener("selectionchange", onSelectionChange);
  }

  function startLookup() {
    pending ??= new AbortController();
    return pending.signal;
  }

  function close(): void {
    if (!activeTrigger) return;
    pending?.abort();
    pending = undefined;
    commands = undefined;
    skills = undefined;
    caretAtOpen = -1;
    if (activeTrigger.launched) launcher.setAttribute("aria-expanded", "false");
    activeTrigger = null;
    clearOptions();
    hideMenu();
  }

  function hideMenu() {
    if (menu.hidden) return;
    bounds?.disconnect();
    viewport.removeEventListener("scroll", fitMenu);
    input.removeEventListener("selectionchange", onSelectionChange);
    menu.hidden = true;
  }

  function clearOptions() {
    activeOptions.length = 0;
    optionButtons.length = 0;
    if (!menu.hidden) {
      list.replaceChildren();
      results.replaceChildren(list);
      menu.replaceChildren(results);
    }
    input.removeAttribute("aria-activedescendant");
  }

  function highlight(index: number, scroll = true): void {
    if (index !== selectedIndex) optionButtons[selectedIndex]!.setAttribute("aria-selected", "false");
    selectedIndex = index;
    const btn = optionButtons[selectedIndex]!;
    btn.setAttribute("aria-selected", "true");
    input.setAttribute("aria-activedescendant", btn.id);
    if (scroll) btn.scrollIntoView({ block: "nearest" });
  }

  function removeMention(label: string): void {
    const text = input.value;
    for (const mention of inlineMentions(text)) {
      if (mention.label !== label) continue;
      let {start, end} = mention;
      if (text[end] === " ") end++;
      else if (text[start - 1] === " " && start > 1 && !/\s/.test(text[start - 2]!)) start--;
      input.setRangeText("", start, end, "end");
      options.onEdited();
      syncTokens();
      break;
    }
  }

  function syncTokens(value = input.value): void {
    const staged = options.getStagedReferences();
    if (
      !commandClaim &&
      staged.length === 0 &&
      tokenBar.childElementCount === 0 &&
      tokenBar.hidden &&
      !value.includes("@") &&
      !value.includes("$")
    ) {
      return;
    }
    let index = 0;
    function show(kind: "command" | "session" | "dir" | "file" | "skill", label: string, ref?: DraftReference) {
      const sessionId = ref?.sourceSessionId;
      const old = tokenBar.children[index++] as HTMLElement | undefined;
      const caption = ref?.pending ? label + " · " + t("composer.referencePending") : label;
      if (old?.classList.contains("rsi-token-" + kind) && old.firstChild!.textContent === caption &&
          old.dataset.sessionRefId === sessionId) return;
      const pill = doc.createElement("span");
      pill.className = "rsi-token-pill rsi-token-" + kind;
      if (kind === "command") pill.dataset.commandPill = label.slice(1);
      else if (kind === "skill") pill.dataset.skillPill = label.slice(1);
      else pill.dataset.referencePill = kind;
      if (sessionId) pill.dataset.sessionRefId = sessionId;
      const text = doc.createElement("span");
      text.textContent = caption;
      text.title = caption;
      const button = doc.createElement("button");
      button.type = "button";
      button.className = "rsi-token-remove";
      button.setAttribute("aria-label", t("composer.removeToken", {label}));
      button.append(icon(doc, "close"));
      button.onclick = () => {
        if (sessionId) {
          const current = options.getStagedReferences().find(item => item.sourceSessionId === sessionId);
          if (current) options.onRemoveStagedReference(current);
        } else if (kind === "command") {
          clearCommandClaim();
          options.onEdited();
        } else removeMention(label);
        input.focus();
      };
      pill.append(text, button);
      if (old) old.replaceWith(pill);
      else tokenBar.append(pill);
    }

    if (commandClaim) show("command", "/" + commandClaim.name);
    if (staged.length > MAXIMUM_MESSAGE_REFERENCES) {
      const old = tokenBar.children[index++];
      if (old?.getAttribute("role") !== "status") {
        const hint = doc.createElement("span");
        hint.setAttribute("role", "status");
        hint.textContent = t("composer.referenceLimit", {limit: MAXIMUM_MESSAGE_REFERENCES});
        if (old) old.replaceWith(hint);
        else tokenBar.append(hint);
      }
    }
    for (const ref of staged) show("session", "@" + ref.label, ref);
    for (const {label} of inlineMentions(value)) {
      const kind = label.startsWith("$") ? "skill" : label.endsWith("/") ? "dir" : "file";
      show(kind, label);
    }
    while (tokenBar.childElementCount > index) tokenBar.lastChild!.remove();
    if (tokenBar.hidden !== (index === 0)) tokenBar.hidden = index === 0;
  }

  function clearCommandClaim() {
    if (!commandClaim) return;
    commandClaim = null;
    syncTokens();
  }

  function replaceRange(replacement: string, trigger: DetectedTrigger): void {
    input.setRangeText(replacement, trigger.start, trigger.end, "end");
  }

  function pickOption(option: TriggerOption, mode: "pick" | "drill"): void {
    const trigger = activeTrigger;
    if (!trigger || caretMoved()) {
      close();
      return;
    }
    dismissedHit = null;

    if (option.kind === "file" || option.kind === "dir") {
      if (mode === "drill") {
        enterFolder(option.mention.endsWith('"') ? option.mention.slice(0, -1) : option.mention, trigger);
        return;
      }
      replaceRange(option.mention + (trigger.end === input.value.length ? " " : ""), trigger);
      options.onEdited();
      input.focus();
      close();
      syncTokens();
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
      replaceRange(option.replacement + trailing, trigger);
      close();
      options.onEdited();
      syncTokens();
      input.focus();
      return;
    }

    if (option.kind !== "command") return;
    if ((option.builtin === "permission" || option.builtin === "model") && !options.canOpenPicker(option.builtin)) {
      close();
      return;
    }
    if (!trigger.launched) replaceRange("", trigger);
    close();
    if (!option.builtin && option.inputKind === "text") {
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
    if (!trigger.launched) options.onEdited();
    if (option.builtin) return options.onExecuteBuiltinCommand(option.builtin);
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

  function enterFolder(mention: string, trigger: DetectedTrigger) {
    replaceRange(mention, trigger);
    options.onEdited();
    input.focus();
    void refresh(input.value, true);
  }

  function menuButton() {
    const button = doc.createElement("button");
    button.type = "button";
    button.tabIndex = -1;
    button.addEventListener("mousedown", event => event.preventDefault());
    return button;
  }

  function renderBreadcrumb(trigger: DetectedTrigger) {
    const nav = doc.createElement("nav");
    nav.className = "rsi-trigger-breadcrumb";
    nav.setAttribute("aria-label", t("composer.folderNav"));
    const segments = trigger.query.split("/");
    const prefix = trigger.quoted ? '@"' : '@';
    let path = "";
    for (let i = 0; i < segments.length; i++) {
      if (i > 0) {
        const separator = doc.createElement("span");
        separator.setAttribute("aria-hidden", "true");
        separator.textContent = "/";
        nav.append(separator);
        path += segments[i - 1] + "/";
      }
      const crumb = menuButton();
      crumb.textContent = i === 0 ? t("composer.folderRoot") : segments[i - 1]!;
      if (i === segments.length - 1) {
        crumb.setAttribute("aria-current", "location");
        crumb.disabled = true;
      } else {
        const mention = prefix + path;
        crumb.addEventListener("click", () => {
          if (trigger === activeTrigger && !caretMoved()) enterFolder(mention, trigger);
        });
      }
      nav.append(crumb);
    }
    menu.prepend(nav);
  }

  function appendSectionHeader(label: string): void {
    const heading = doc.createElement("div");
    heading.className = "rsi-trigger-section";
    heading.setAttribute("aria-hidden", "true");
    heading.textContent = label;
    list.append(heading);
  }

  function appendOptionButton(option: TriggerOption, index: number, prefix: string): void {
    const btn = menuButton();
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
      const path = option.displayPath;
      main.textContent = "@" + (prefix && path.startsWith(prefix) ? path.slice(prefix.length) : path);
      btn.title = "@" + path;
      if (prefix) btn.setAttribute("aria-label", btn.title);
      if (option.kind === "dir") btn.setAttribute("aria-keyshortcuts", "Tab");
    } else if (option.kind === "session") {
      main.textContent = `@${option.title}`;
      meta.textContent = option.cwd;
    } else if (option.kind === "skill") {
      main.textContent = option.replacement;
      meta.textContent = option.description;
    } else if (option.kind === "command") {
      const name = "/" + option.name;
      if (activeTrigger?.launched && option.description) {
        if (option.builtin === "file") btn.append(icon(doc, "file-plus"));
        main.textContent = option.description;
        meta.textContent = name;
      } else {
        main.textContent = name;
        meta.textContent = option.description;
      }
    }

    btn.append(main);
    if (meta.textContent) btn.append(meta);
    btn.addEventListener("click", () => {
      if (optionButtons[index] === btn) pickOption(option, "pick");
    });
    list.append(btn);
    optionButtons.push(btn);
    if (option.kind === "dir") {
      const drill = menuButton();
      drill.className = "rsi-trigger-drill";
      drill.style.gridRow = String(list.childElementCount);
      drill.title = t("composer.drillHint", {path: option.displayPath});
      drill.setAttribute("aria-label", drill.title);
      const key = doc.createElement("kbd");
      key.textContent = "Tab";
      key.setAttribute("aria-hidden", "true");
      btn.append(key);
      drill.append(icon(doc, "chevron-down"));
      drill.addEventListener("click", () => {
        if (optionButtons[index] === btn) pickOption(option, "drill");
      });
      results.append(drill);
    }
  }

  async function refresh(text = input.value, drilled = false): Promise<void> {
    syncTokens(text);
    if (!activeTrigger && !text.includes("@") && !text.includes("/") && !text.includes("$")) {
      dismissedHit = null;
      return;
    }
    const pos = input.selectionStart;
    if (pos !== input.selectionEnd) return close();
    const detected = detectComposerTrigger(text, pos, {
      hasCommandClaim: commandClaim !== null,
    });
    if (!detected) {
      dismissedHit = null;
      return close();
    }
    if (dismissedHit && sameTrigger(dismissedHit, detected)) return;
    dismissedHit = null;
    if (pending && activeTrigger && !activeTrigger.launched && sameTrigger(activeTrigger, detected)) return;
    if (detected.trigger !== "@" && activeTrigger?.trigger === detected.trigger
      && activeTrigger.start === detected.start && !activeTrigger.launched) {
      clearOptions();
    } else {
      close();
    }
    await show(detected, drilled);
  }

  function toggleCommands() {
    const open = activeTrigger?.launched;
    close();
    input.focus();
    if (open) return;
    const {selectionStart: start, selectionEnd: end} = input;
    void show({
      trigger: "/", query: "", quoted: false, start, end, launched: true,
      leading: !/\S/.test(input.value.slice(0, start)),
    });
  }

  function builtin(name: Builtin) {
    return {
      kind: "command", name, description: t("composer.command." + name),
      builtin: name, id: "builtin-" + name, inputKind: "none", inputHint: "",
      acceptsAttachments: false, revision: null,
    } satisfies TriggerOption;
  }

  async function show(detected: ActiveTrigger, drilled = false) {
    caretAtOpen = input.selectionStart;
    activeTrigger = detected;
    let fileCount = 0;
    let commandNames:Set<string> | undefined;
    if (detected.trigger === "@") {
      let query = detected.query;
      if (/^(?:[\\/]|[a-z]:[\\/])/i.test(query)) {
        query = mentionPath(query, options.getSessionDirectory().activeWorkspace?.path);
        if (query === ".") query = "";
      }
      const files = await options.lookupFiles(query, startLookup());
      if (activeTrigger !== detected) return;
      for (const item of files) {
        // Only labels with a replacement character might have lost filename bytes.
        if (item.display_path.includes("\uFFFD") && workspacePathHex(item.display_path) !== item.path) continue;
        const dir = item.kind === "directory";
        const displayPath = dir ? item.display_path + "/" : item.display_path;
        const mention = formatMention(displayPath, detected.quoted);
        if (mention) activeOptions.push({kind: dir ? "dir" : "file", displayPath, mention});
      }
      fileCount = activeOptions.length;
      const references = options.getStagedReferences();
      if (!detected.quoted && references.length < MAXIMUM_MESSAGE_REFERENCES) {
        const lowerQuery = detected.query.toLowerCase();
        const { sessions, activeSessionId } = options.getSessionDirectory();
        for (const item of sessions) {
          if (item.sessionId === activeSessionId || item.archived || item.draftKind) continue;
          if (!canReference(references,item.sessionId)) continue;
          if (lowerQuery && !item.title?.toLowerCase().includes(lowerQuery)) continue;
          activeOptions.push({kind: "session", sessionId: item.sessionId, title: item.title ?? item.sessionId, cwd: item.cwd});
          if (activeOptions.length === fileCount + 6) break;
        }
      }
    } else if (detected.trigger === "/") {
      if (detected.launched) {
        launcher.setAttribute("aria-expanded", "true");
        list.setAttribute("aria-label", t("composer.triggerSuggestions"));
        const file = builtin("file");
        activeOptions.push(file);
        appendOptionButton(file, 0, "");
        showList();
      }
      commands ??= options.lookupCommands(startLookup());
      if (!detected.launched) skills ??= options.lookupSkills(startLookup());
      const hostResult = await commands;
      if (activeTrigger !== detected) return;
      if (!hostResult.revision && options.getSessionDirectory().activeSessionId) commands = undefined;
      const lowerQuery = detected.query.toLowerCase();
      const seen = commandNames = new Set<string>();
      for (const cmd of hostResult.commands) {
        const permission = cmd.id === "rsi.permission.select";
        if (permission && !options.canOpenPicker("permission")) continue;
        if (cmd.inputKind === "text" && (!detected.leading || commandClaim)) continue;
        const name = cmd.name.toLowerCase();
        seen.add(name);
        if (detected.launched && name === "file") continue;
        const description = permission ? t("composer.command.permission")
          : cmd.id === "rsi.goal.command" ? t("composer.command.goal") : cmd.description;
        if (lowerQuery && !name.includes(lowerQuery) && !description.toLowerCase().includes(lowerQuery)) continue;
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
      for (const name of ["file", "model", "feedback", "compact", "clear"] as const) {
        if (seen.has(name) || (name === "file" && detected.launched)) continue;
        if ((name === "compact" || name === "feedback") && !options.getSessionDirectory().activeSessionId) continue;
        if (name === "model" && !options.canOpenPicker("model")) continue;
        seen.add(name);
        const option = builtin(name);
        if (lowerQuery && !name.includes(lowerQuery) && !option.description.toLowerCase().includes(lowerQuery)) continue;
        activeOptions.push(option);
      }
      if (activeOptions.length > optionButtons.length) {
        appendSectionHeader(t("composer.section.commands"));
        for (let i=optionButtons.length;i<activeOptions.length;i++) appendOptionButton(activeOptions[i]!,i,"");
        showList();
      }
    }
    if (detected.trigger !== "@" && !detected.launched) {
      const matches = await (skills ??= options.lookupSkills(startLookup()));
      if (activeTrigger !== detected) return;
      const lowerQuery = detected.query.toLowerCase();
      for (const sk of matches) {
        if (lowerQuery && !sk.name.toLowerCase().includes(lowerQuery) && !sk.description.toLowerCase().includes(lowerQuery)) {
          continue;
        }
        const slash = detected.trigger === "/" && detected.leading;
        const conflict = sk.name === "skill" || commandNames?.has(sk.name.toLowerCase());
        activeOptions.push({
          kind: "skill",
          replacement: slash ? (conflict ? "/skill " : "/") + sk.name : "$" + sk.name,
          description: sk.model_readable === false ? t("composer.userOnly")+" · "+sk.description : sk.description,
        });
      }
    }

    pending = undefined;
    const prefix = drilled ? detected.query : "";
    if (prefix) renderBreadcrumb(detected);
    if (!activeOptions.length) {
      if (!prefix) return hideMenu();
      const empty = doc.createElement("div");
      empty.setAttribute("role", "status");
      empty.textContent = t("files.noMatches");
      results.append(empty);
      list.hidden = true;
      openMenu();
      return;
    }

    const sessions = detected.trigger === "@" && activeOptions.length > fileCount;
    if (!detected.launched) {
      list.setAttribute("aria-label", t(detected.trigger === "@" && !sessions ? "composer.fileSuggestions" : "composer.triggerSuggestions"));
    }
    if (detected.trigger === "@") {
      if (fileCount && sessions) appendSectionHeader(t("composer.section.files"));
    } else if (activeOptions.length > optionButtons.length) {
      appendSectionHeader(t("composer.section.skills"));
    }
    const preserve = optionButtons.length > 0;
    for (let index = optionButtons.length; index < activeOptions.length; index++) {
      if (sessions && index === fileCount) appendSectionHeader(t("composer.section.sessions"));
      appendOptionButton(activeOptions[index]!, index, prefix);
    }
    showList(preserve);
  }

  function showList(preserve = false) {
    list.style.gridRow = "1 / span " + list.childElementCount;
    if (menu.hidden) {
      list.hidden = false;
      openMenu();
    } else if (preserve || activeTrigger?.launched) {
      return;
    }
    selectedIndex = 0;
    highlight(0, false);
  }

  function caretMoved() {
    return input.selectionStart !== caretAtOpen || input.selectionEnd !== (activeTrigger?.launched ? activeTrigger.end : caretAtOpen);
  }
  const onSelectionChange = () => {
    if (caretAtOpen >= 0 && caretMoved()) close();
  };
  input.addEventListener("compositionstart", close);
  input.addEventListener("blur", close);

  function keyDown(event: KeyboardEvent): boolean {
    if (event.isComposing || event.keyCode === 229) return false;
    if (event.target !== input || event.altKey || event.ctrlKey || event.metaKey) return false;

    if (event.key === "Backspace" && commandClaim && input.value === "" && input.selectionStart === 0) {
      clearCommandClaim();
      options.onEdited();
      event.preventDefault();
      return true;
    }

    if (event.key === "Escape" && (pending || !menu.hidden)) {
      dismissedHit = activeTrigger?.launched ? null : activeTrigger;
      close();
      event.preventDefault();
      return true;
    }

    if (menu.hidden || event.shiftKey || !optionButtons.length) return false;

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
    isActive: () => activeTrigger !== null || pending !== undefined || !menu.hidden,
    refresh,
    close,
    keyDown,
    getCommandClaim: () => commandClaim,
    clearCommandClaim,
    syncTokens,
    refreshLabels,
    dispose() {
      close();
      input.removeEventListener("selectionchange", onSelectionChange);
      input.removeEventListener("blur", close);
      input.removeEventListener("compositionstart", close);
      launcher.onmousedown = launcher.onclick = null;
      input.removeAttribute("aria-controls");
      input.removeAttribute("aria-autocomplete");
      tokenBar.remove();
    },
  };
}
