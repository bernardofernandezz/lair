// Keyboard shortcuts of the app shell, and how they read on this platform.

const mac = typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform);

/** A shortcut: a key with Ctrl (⌘ on a Mac), and Shift when `shift`. */
export type Shortcut = { key: string; shift?: boolean };

export const SHORTCUTS = {
  newChat: { key: "O", shift: true },
  search: { key: "K" },
  sidebar: { key: "B" },
  chat: { key: "1" },
  code: { key: "2" },
} satisfies Record<string, Shortcut>;

/** How a shortcut reads here: `⇧⌘O` on a Mac, `Ctrl+Shift+O` elsewhere. */
export const kbd = ({ key, shift }: Shortcut) => (mac ? `${shift ? "⇧" : ""}⌘${key}` : `Ctrl+${shift ? "Shift+" : ""}${key}`);

/** Whether a key press is `s`; `e.key` is upper-cased by Shift, so the letter is compared either way. */
export const pressed = (e: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "shiftKey" | "altKey">, s: Shortcut) =>
  (mac ? e.metaKey : e.ctrlKey) && !e.altKey && !!s.shift === e.shiftKey && e.key.toUpperCase() === s.key;
