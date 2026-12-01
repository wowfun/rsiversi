export interface ShortcutSpec {
  id: string;
  /** e.g. "Mod+k", "Mod+Enter", "Escape", "Mod+b", "Mod+j" */
  combo: string;
  allowInInput?: boolean;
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
  readonly #items = new Map<string, ShortcutSpec>();

  register(spec: ShortcutSpec): () => void {
    this.#items.set(spec.id, spec);
    return () => {
      if (this.#items.get(spec.id) === spec) {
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
    const modPressed = event.metaKey || event.ctrlKey;
    const eventKey = event.key.toLowerCase();

    for (const spec of this.#items.values()) {
      if (inEditable && !spec.allowInInput) continue;
      const parsed = normalizeCombo(spec.combo);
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
