// Per-browser preferences. Storage can be unavailable (private mode, blocked site data); the UI works without it.

type Key = "token" | "model" | "effort" | "sidebar" | "theme";

export type ThemePref = "system" | "dark" | "light";

export function load(key: Key): string {
  try {
    return localStorage.getItem(`lair.${key}`) ?? "";
  } catch {
    return "";
  }
}

export function save(key: Key, value: string) {
  try {
    if (value) localStorage.setItem(`lair.${key}`, value);
    else localStorage.removeItem(`lair.${key}`);
  } catch {}
}

export function loadTheme(): ThemePref {
  const v = load("theme");
  return v === "dark" || v === "light" ? v : "system";
}

export function applyTheme(pref: ThemePref) {
  const root = document.documentElement;
  if (pref === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", pref);
}
