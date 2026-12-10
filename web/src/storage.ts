// Per-browser preferences. Storage can be unavailable (private mode, blocked site data); the UI works without it.

import { LOCALES, systemLocale, type Locale } from "./i18n";

type Key = "token" | "model" | "effort" | "sidebar" | "theme" | "lang" | "mode" | "folder" | "agentMode" | "voice";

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

export type LangPref = Locale | "system";

export function loadLang(): LangPref {
  const v = load("lang");
  return Object.hasOwn(LOCALES, v) ? (v as Locale) : "system";
}

/** The language a preference means: the saved one, or the browser's when it is "system". */
export const langOf = (pref: LangPref): Locale => (pref === "system" ? systemLocale() : pref);
