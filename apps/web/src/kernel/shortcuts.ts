export interface ShortcutSpec {
  id: string;
  /** e.g. "Mod+k", "Mod+Enter", "Escape", "Mod+b", "Mod+j" */
  combo: string;
  allowInInput?: boolean;
  target?: EventTarget;
  handler: (event: KeyboardEvent) => void;
}

function normalizeCombo(combo: string): { mod: boolean; shift: boolean; alt: boolean; key: string } {
  const parts = combo.split("+").map(p => p.trim().toLowerCase());
  const key = parts.at(-1) ?? "";
  return {
    mod: parts.includes("mod"),
    shift: parts.includes("shift"),
    alt: parts.includes("alt"),
    key,
  };
}

export class ShortcutRegistry {
  readonly #items = new Map<string, ShortcutSpec & { chord: ReturnType<typeof normalizeCombo> }>();
  readonly #apple = typeof navigator !== "undefined" && /Mac|iPhone|iPad|iPod/i.test(navigator.platform);

  register(spec: ShortcutSpec): () => void {
    const item = { ...spec, chord: normalizeCombo(spec.combo) };
    this.#items.set(spec.id, item);
    return () => {
      if (this.#items.get(spec.id) === item) {
        this.#items.delete(spec.id);
      }
    };
  }

  handleKeyDown = (event: KeyboardEvent): boolean => {
    const target = event.target as HTMLElement | null;
    const inEditable = Boolean(
      target &&
        (target.tagName === "INPUT" ||
          target.tagName === "TEXTAREA" ||
          target.tagName === "SELECT" ||
          target.isContentEditable),
    );
    if (this.#apple ? event.ctrlKey : event.metaKey) return false;
    const modPressed = this.#apple ? event.metaKey : event.ctrlKey;
    const eventKey = event.key.toLowerCase();

    for (const spec of this.#items.values()) {
      if (spec.target && spec.target !== target) continue;
      if (inEditable && !spec.allowInInput && !spec.target) continue;
      const parsed = spec.chord;
      if (
        parsed.mod === modPressed &&
        parsed.shift === event.shiftKey &&
        parsed.alt === event.altKey &&
        parsed.key === eventKey
      ) {
        event.preventDefault();
        spec.handler(event);
        return true;
      }
    }
    return false;
  };
}
