import {referenceIcon, type DraftEdit, type DraftInput} from "./draft-editor.ts";
import {formatMention, mentionPath} from "./mentions.ts";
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

export type TriggerKind = "/" | "@";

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
 * Pure trigger detector for `/` and `@` (including `@"path with spaces"`).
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
  if (!at && !before.includes("/")) return null;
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
  const token = /(?<=^|[\s([{])([/@])(\S*)/g;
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

export interface RichComposerController {
  readonly tokenBar: HTMLElement;
  isActive(): boolean;
  refresh(edit?: DraftEdit): void | Promise<void>;
  close(): void;
  keyDown(event: KeyboardEvent): boolean;
  getCommandClaim(): CommandClaim | null;
  clearCommandClaim(): void;
  syncTokens(): void;
  refreshLabels(): void;
  refreshCommands(): void;
  dispose(): void;
}

export interface RichComposerOptions {
  doc: Document;
  input: DraftInput;
  list: HTMLElement;
  launcher: HTMLButtonElement;
  viewport: HTMLElement;
  lookupFiles: (query: string, request: {signal: AbortSignal; refreshAfter(delayMs:number):void}) => Promise<WorkspacePathCandidate[]>;
  getSessionDirectory: () => Pick<WorkbenchModelState, "sessions" | "activeSessionId" | "activeWorkspace">;
  lookupCommands: (signal: AbortSignal) => Promise<{ revision: CommandRevisionWire | null; commands: SessionCommandDescriptor[] }>;
  lookupSkills: (signal: AbortSignal) => Promise<SessionSkillDescriptor[]>;
  getStagedReferences: () => readonly DraftReference[];
  onCaptureSessionReference: (sessionId: string, label: string) => Promise<void>;
  onRemoveStagedReference: (ref: DraftReference) => void;
  canRunSessionCommands: () => boolean;
  canOpenPicker: (name: "permission" | "model") => boolean;
  onExecuteBuiltinCommand: (builtin: Builtin) => void;
  onExecuteBareCommand: (cmd: SessionCommandDescriptor, revision: CommandRevisionWire | null) => void;
  onEdited: (edit?: DraftEdit) => void;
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

  const tokenBar = doc.createElement("span");
  tokenBar.className = "rsi-composer-tokens";
  tokenBar.hidden = true;

  const loadingRow = doc.createElement("div");
  loadingRow.className = "rsi-trigger-loading";
  loadingRow.setAttribute("role","status");
  loadingRow.setAttribute("aria-label",t("workspace.loading"));
  let updateReferences: (()=>void) | undefined;
  let fileQuery: AbortController | undefined;
  let refreshTimer: ReturnType<typeof setTimeout> | undefined;
  let navigated = false;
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
    doc.addEventListener("selectionchange", onSelectionChange);
  }

  function startLookup() {
    pending ??= new AbortController();
    return pending.signal;
  }

  function cancelQuery() {
    updateReferences = undefined;
    fileQuery?.abort();
    fileQuery = undefined;
    clearTimeout(refreshTimer);
    refreshTimer = undefined;
    navigated = false;
  }

  function showLoading() {
    results.append(loadingRow);
    if (menu.hidden) openMenu();
  }

  function close(): void {
    if (!activeTrigger) return;
    cancelQuery();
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
    doc.removeEventListener("selectionchange", onSelectionChange);
    menu.hidden = true;
  }

  function clearOptions() {
    activeOptions.length = 0;
    optionButtons.length = 0;
    selectedIndex = 0;
    if (!menu.hidden) {
      list.replaceChildren();
      results.replaceChildren(list);
      menu.replaceChildren(results);
    }
    input.removeAttribute("aria-activedescendant");
  }

  function highlight(index: number, scroll = true): void {
    if (index !== selectedIndex) optionButtons[selectedIndex]?.setAttribute("aria-selected", "false");
    selectedIndex = index;
    const btn = optionButtons[selectedIndex]!;
    btn.setAttribute("aria-selected", "true");
    input.setAttribute("aria-activedescendant", btn.id);
    if (scroll) btn.scrollIntoView({ block: "nearest" });
  }

  function syncTokens(): void {
    updateReferences?.();
    const staged = options.getStagedReferences();
    if (!commandClaim && !staged.length && tokenBar.hidden) return;
    let index = 0;
    function show(kind: "command" | "session", label: string, ref?: DraftReference) {
      const sessionId = ref?.sourceSessionId;
      const old = tokenBar.children[index++] as HTMLElement | undefined;
      const caption = ref?.pending ? label + " · " + t("composer.referencePending") : label;
      if (old?.classList.contains("rsi-token-" + kind) && old.children[kind === "session" ? 1 : 0]!.textContent === caption &&
          old.dataset.sessionRefId === sessionId) return;
      const pill = doc.createElement("span");
      pill.className = "rsi-token-pill rsi-token-" + kind;
      if (kind === "command") pill.dataset.commandPill = label.slice(1);
      else pill.dataset.referencePill = kind;
      if (sessionId) {
        pill.dataset.sessionRefId = sessionId;
        pill.append(referenceIcon(doc,"session"));
      }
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
        }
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
    while (tokenBar.childElementCount > index) tokenBar.lastChild!.remove();
    if (tokenBar.hidden !== (index === 0)) tokenBar.hidden = index === 0;
    input.syncReferenceIcons();
  }

  function clearCommandClaim() {
    if (!commandClaim) return;
    commandClaim = null;
    syncTokens();
  }

  function replaceRange(replacement: string, trigger: DetectedTrigger): void {
    input.setRangeText(replacement, trigger.start, trigger.end);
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
      options.onEdited(input.readEdit(true));
      input.focus();
      close();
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
      options.onEdited(input.readEdit(true));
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
    const edit = input.readEdit();
    options.onEdited(edit);
    input.focus();
    void refresh(edit, true);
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
      main.textContent = activeTrigger?.trigger === "@" ? "@" + option.replacement.slice(1) : option.replacement;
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

  function refresh({text,caret} = input.readEdit(), drilled = false) {
    if (!activeTrigger && !text.includes("@") && !text.includes("/")) {
      dismissedHit = null;
      return;
    }
    const {start:pos,end} = caret ?? input.selection();
    if (pos !== end) return close();
    const detected = detectComposerTrigger(text, pos, {
      hasCommandClaim: commandClaim !== null,
    });
    if (!detected) {
      dismissedHit = null;
      return close();
    }
    if (dismissedHit && sameTrigger(dismissedHit, detected)) return;
    dismissedHit = null;
    if ((pending || fileQuery) && activeTrigger && !activeTrigger.launched && sameTrigger(activeTrigger, detected)) return updateReferences?.();
    if (activeTrigger?.trigger === detected.trigger && activeTrigger.start === detected.start && !activeTrigger.launched) {
      cancelQuery();
      clearOptions();
    } else {
      close();
    }
    return show(detected, drilled, pos);
  }

  function toggleCommands() {
    const open = activeTrigger?.launched;
    close();
    input.focus();
    if (open) return;
    const {start,end} = input.selection();
    void show({
      trigger: "/", query: "", quoted: false, start, end, launched: true,
      leading: !/\S/.test(input.value.slice(0, start)),
    });
  }

  function addCommand(option: TriggerOption, exact: boolean) {
    if (exact) activeOptions.unshift(option);
    else activeOptions.push(option);
  }

  function builtin(name: Builtin) {
    return {
      kind: "command", name, description: t("composer.command." + name),
      builtin: name, id: "builtin-" + name, inputKind: "none", inputHint: "",
      acceptsAttachments: false, revision: null,
    } satisfies TriggerOption;
  }

  function matchingSkills(matches: SessionSkillDescriptor[], trigger:DetectedTrigger, commandNames?:Set<string>) {
    const query = trigger.query.toLowerCase();
    const choices: TriggerOption[] = [];
    for (const sk of matches) {
      if (query && !sk.name.toLowerCase().includes(query) && !sk.description.toLowerCase().includes(query)) continue;
      const slash = trigger.trigger === "/" && trigger.leading;
      const conflict = sk.name === "skill" || commandNames?.has(sk.name.toLowerCase());
      choices.push({
        kind: "skill",
        replacement: slash ? (conflict ? "/skill " : "/") + sk.name : "$" + sk.name,
        description: sk.model_readable === false ? t("composer.userOnly")+" · "+sk.description : sk.description,
      });
    }
    return choices;
  }

  function matchingSessions(query: string) {
    const references = options.getStagedReferences();
    const choices: TriggerOption[] = [];
    if (references.length >= MAXIMUM_MESSAGE_REFERENCES) return choices;
    const {sessions, activeSessionId} = options.getSessionDirectory();
    for (const item of sessions) {
      if (item.sessionId === activeSessionId || item.archived || item.draftKind) continue;
      if (!canReference(references,item.sessionId)) continue;
      if (query && !item.title?.toLowerCase().includes(query)) continue;
      choices.push({kind:"session",sessionId:item.sessionId,title:item.title ?? item.sessionId,cwd:item.cwd});
      if (choices.length === 6) break;
    }
    return choices;
  }

  async function showMentions(detected:ActiveTrigger, drilled:boolean) {
    let query = detected.query;
    if (/^(?:[\\/]|[a-z]:[\\/])/i.test(query)) {
      query = mentionPath(query, options.getSessionDirectory().activeWorkspace?.path);
      if (query === ".") query = "";
    }
    const pathsOnly = drilled || detected.quoted || query.includes("/");
    let sessions = pathsOnly ? [] : matchingSessions(query.toLowerCase());
    const prefix = drilled ? detected.query : "";
    let skillChoices: TriggerOption[] = [];
    let files: TriggerOption[] = [];
    let loadingFiles = true;
    let loadingSkills = !pathsOnly;

    const paint = () => {
      const selected = activeOptions[selectedIndex];
      const loading = loadingSkills || loadingFiles;
      clearOptions();
      if (prefix) renderBreadcrumb(detected);
      const mixed = !!(sessions.length || skillChoices.length);
      list.setAttribute("aria-label",t(mixed ? "composer.triggerSuggestions" : "composer.fileSuggestions"));
      const section = (title:string, items:TriggerOption[]) => {
        if (!items.length) return;
        if (mixed) appendSectionHeader(title);
        for (const option of items) {
          appendOptionButton(option,activeOptions.length,prefix);
          activeOptions.push(option);
        }
      };
      section(t("composer.section.files"),files);
      section(t("composer.section.skills"),skillChoices);
      section(t("composer.section.sessions"),sessions);
      if (activeOptions.length) {
        showList();
        if (selected && navigated) {
          const retained = activeOptions.findIndex(option => option === selected ||
            ("mention" in option && "mention" in selected && option.mention === selected.mention) ||
            (option.kind === "session" && selected.kind === "session" && option.sessionId === selected.sessionId));
          if (retained >= 0) highlight(retained);
        }
      } else if (!loading && !prefix) return hideMenu();
      else {
        list.hidden = true;
        openMenu();
      }
      if (loading) results.append(loadingRow);
      else if (!activeOptions.length) {
        const empty = doc.createElement("div");
        empty.setAttribute("role","status");
        empty.textContent = t("files.noMatches");
        results.append(empty);
      }
    };

    const {signal} = fileQuery = new AbortController();
    const loadFiles = async () => {
      let delay:number | undefined;
      const matches = await options.lookupFiles(query,{signal,refreshAfter(ms) { delay = ms; }});
      if (signal.aborted) return;
      files = [];
      for (const item of matches) {
        if (item.display_path.includes("\uFFFD") && workspacePathHex(item.display_path) !== item.path) continue;
        const dir = item.kind === "directory";
        const displayPath = dir ? item.display_path + "/" : item.display_path;
        const mention = formatMention(displayPath,detected.quoted);
        if (mention) files.push({kind:dir ? "dir" : "file", displayPath, mention});
      }
      loadingFiles = false;
      paint();
      if (delay !== undefined) refreshTimer = setTimeout(loadFiles,delay);
    };
    if (!pathsOnly) updateReferences = () => {
      sessions = matchingSessions(query.toLowerCase());
      paint();
    };
    const paths = loadFiles();
    const available = pathsOnly ? undefined : (skills ??= options.lookupSkills(startLookup()));
    if (sessions.length) paint();
    else showLoading();
    if (available) {
      const matches = await available;
      if (activeTrigger !== detected) return;
      skillChoices = matchingSkills(matches,detected);
      loadingSkills = false;
      if (skillChoices.length || !loadingFiles) paint();
    }
    await paths;
  }

  async function show(detected: ActiveTrigger, drilled = false, caret = detected.start) {
    caretAtOpen = caret;
    activeTrigger = detected;
    if (detected.trigger === "@") return showMentions(detected,drilled);
    let commandNames: Set<string>;
    {
      if (detected.launched) {
        launcher.setAttribute("aria-expanded", "true");
        list.setAttribute("aria-label", t("composer.triggerSuggestions"));
        const file = builtin("file");
        activeOptions.push(file);
        appendOptionButton(file, 0, "");
        showList();
      } else showLoading();
      const {activeSessionId} = options.getSessionDirectory();
      const canRun = options.canRunSessionCommands();
      if (canRun) commands ??= options.lookupCommands(startLookup());
      if (!detected.launched) skills ??= options.lookupSkills(startLookup());
      const hostResult = await commands;
      if (activeTrigger !== detected) return;
      if (!hostResult?.revision) commands = undefined;
      const lowerQuery = detected.query.toLowerCase();
      const seen = commandNames = new Set<string>();
      if (hostResult) for (const cmd of hostResult.commands) {
        const permission = cmd.id === "rsi.permission.select";
        if (permission && !options.canOpenPicker("permission")) continue;
        if (cmd.inputKind === "text" && (!detected.leading || commandClaim)) continue;
        const {name} = cmd;
        seen.add(name);
        if (detected.launched && name === "file") continue;
        const description = permission ? t("composer.command.permission")
          : cmd.id === "rsi.goal.command" ? t("composer.command.goal")
          : cmd.id === "rsi.plan-policy.command" ? t("composer.command.plan")
          : cmd.description;
        if (lowerQuery && !name.includes(lowerQuery) && !description.toLowerCase().includes(lowerQuery)) continue;
        addCommand({
          kind: "command",
          id: cmd.id,
          name,
          description,
          builtin: permission ? "permission" : undefined,
          inputKind: cmd.inputKind,
          inputHint: cmd.inputHint,
          acceptsAttachments: cmd.acceptsAttachments,
          revision: hostResult.revision,
        }, name === lowerQuery);
      }
      for (const name of ["file", "model", "feedback", "compact", "clear"] as const) {
        if (seen.has(name) || (name === "file" && detected.launched)) continue;
        if (name === "compact" && !canRun) continue;
        if ((name === "compact" || name === "feedback") && !activeSessionId) continue;
        if (name === "model" && !options.canOpenPicker("model")) continue;
        seen.add(name);
        const option = builtin(name);
        if (lowerQuery && !name.includes(lowerQuery) && !option.description.toLowerCase().includes(lowerQuery)) continue;
        addCommand(option, name === lowerQuery);
      }
      if (activeOptions.length > optionButtons.length) {
        appendSectionHeader(t("composer.section.commands"));
        for (let i=optionButtons.length;i<activeOptions.length;i++) appendOptionButton(activeOptions[i]!,i,"");
        showList();
      }
    }
    if (!detected.launched) {
      const matches = await skills!;
      if (activeTrigger !== detected) return;
      activeOptions.push(...matchingSkills(matches,detected,commandNames));
    }
    pending = undefined;
    loadingRow.remove();
    if (!activeOptions.length) return hideMenu();
    list.setAttribute("aria-label",t("composer.triggerSuggestions"));
    if (activeOptions.length > optionButtons.length) {
      appendSectionHeader(t("composer.section.skills"));
      const preserve = optionButtons.length > 0;
      for (let i=optionButtons.length; i<activeOptions.length; i++) appendOptionButton(activeOptions[i]!,i,"");
      showList(preserve);
    }
  }

  function showList(preserve = false) {
    list.style.gridRow = "1 / span " + list.childElementCount;
    list.hidden = false;
    if (menu.hidden) {
      openMenu();
    } else if (preserve || activeTrigger?.launched) {
      return;
    }
    selectedIndex = 0;
    highlight(0, false);
  }

  function caretMoved() {
    const {start,end} = input.selection();
    return start !== caretAtOpen || end !== (activeTrigger?.launched ? activeTrigger.end : caretAtOpen);
  }
  const onSelectionChange = () => {
    if (caretAtOpen >= 0 && caretMoved()) close();
  };
  input.addEventListener("compositionstart", close);
  input.addEventListener("blur", close);

  function keyDown(event: KeyboardEvent): boolean {
    if (event.isComposing || event.keyCode === 229) return false;
    if (event.target !== input || event.altKey || event.ctrlKey || event.metaKey) return false;

    if (event.key === "Backspace" && commandClaim && input.value === "" && input.selection().start === 0) {
      clearCommandClaim();
      options.onEdited();
      event.preventDefault();
      return true;
    }

    if ((event.key === "Escape" || (event.key === "Tab" && event.shiftKey)) && !menu.hidden) {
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
        navigated = true;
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
    refreshCommands() {
      if (activeTrigger?.trigger !== "/") return;
      const trigger = activeTrigger;
      const caret = caretAtOpen;
      close();
      void show({...trigger}, false, caret);
    },
    dispose() {
      close();
      doc.removeEventListener("selectionchange", onSelectionChange);
      input.removeEventListener("blur", close);
      input.removeEventListener("compositionstart", close);
      launcher.onmousedown = launcher.onclick = null;
      input.removeAttribute("aria-controls");
      input.removeAttribute("aria-autocomplete");
      tokenBar.remove();
    },
  };
}
