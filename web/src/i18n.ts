// UI language: message catalogs in ./locales, English bundled and the rest loaded when picked.
import { useSyncExternalStore } from "react";
import en from "./locales/en.json";

export type Catalog = typeof en;
/** A message that changes with a count `n`: one form per `Intl.PluralRules` category, `other` always there. */
export type Plural = Partial<Record<Intl.LDMLPluralRule, string>> & { other: string };
type Vars = Record<string, string | number>;

/** Every language, named in itself, as the switcher lists them. */
export const LOCALES = {
  en: "English",
  "pt-BR": "Português (Brasil)",
  es: "Español",
  fr: "Français",
  de: "Deutsch",
  "zh-CN": "简体中文",
  ja: "日本語",
  ko: "한국어",
  hi: "हिन्दी",
  ar: "العربية",
  ru: "Русский",
  id: "Bahasa Indonesia",
  tr: "Türkçe",
} as const;
export type Locale = keyof typeof LOCALES;

// One chunk per language, so the first load carries only English.
const LOADERS: Record<Exclude<Locale, "en">, () => Promise<{ default: unknown }>> = {
  "pt-BR": () => import("./locales/pt-BR.json"),
  es: () => import("./locales/es.json"),
  fr: () => import("./locales/fr.json"),
  de: () => import("./locales/de.json"),
  "zh-CN": () => import("./locales/zh-CN.json"),
  ja: () => import("./locales/ja.json"),
  ko: () => import("./locales/ko.json"),
  hi: () => import("./locales/hi.json"),
  ar: () => import("./locales/ar.json"),
  ru: () => import("./locales/ru.json"),
  id: () => import("./locales/id.json"),
  tr: () => import("./locales/tr.json"),
};

const RTL = new Set<Locale>(["ar"]);

let locale: Locale = "en";
let active: unknown = en;
const listeners = new Set<() => void>();

export const currentLocale = () => locale;

/** The first of the browser's languages lair speaks, matched exactly, then by language alone (pt-PT → pt-BR). */
export function match(wanted: readonly string[]): Locale {
  const all = Object.keys(LOCALES) as Locale[];
  for (const w of wanted) {
    const hit = all.find((l) => l.toLowerCase() === w.toLowerCase()) ?? all.find((l) => l.split("-")[0] === w.toLowerCase().split("-")[0]);
    if (hit) return hit;
  }
  return "en";
}

export const systemLocale = () => match(typeof navigator === "undefined" ? [] : (navigator.languages ?? [navigator.language]));

let asked = 0;

/** Switches the UI to `l`, loading its catalog first; a failed load keeps English. Only the latest call
 *  applies, so a slow catalog can't land after a quicker pick made since. */
export async function setLocale(l: Locale) {
  const mine = ++asked;
  let catalog: unknown = en;
  try {
    catalog = l === "en" ? en : (await LOADERS[l]()).default;
  } catch {
    l = "en";
  }
  if (mine === asked) install(l, catalog);
}

/** Makes `catalog` the one every message reads, for `l`, and sets `<html lang dir>`. */
export function install(l: Locale, catalog: unknown) {
  [locale, active] = [l, catalog];
  if (typeof document !== "undefined") {
    document.documentElement.lang = l;
    document.documentElement.dir = RTL.has(l) ? "rtl" : "ltr";
  }
  listeners.forEach((f) => f());
}

/** Re-renders the caller when the language changes. */
export function useLocale(): Locale {
  return useSyncExternalStore(
    (f) => (listeners.add(f), () => listeners.delete(f)),
    () => locale,
  );
}

const isPlural = (v: unknown): v is Plural => !!v && typeof v === "object" && typeof (v as Plural).other === "string";

/** The message at `path` in `catalog`, if it has the shape English has there. */
export function lookup(catalog: unknown, path: string[], shape: unknown): unknown {
  const v = path.reduce<unknown>((o, k) => (o && typeof o === "object" ? (o as Record<string, unknown>)[k] : undefined), catalog);
  if (typeof shape === "string") return typeof v === "string" ? v : undefined;
  return isPlural(shape) && isPlural(v) ? v : undefined;
}

/** A live view of one namespace: each read answers in the current language, or in English where it has no message. */
export function messages<N extends keyof Catalog>(ns: N): Catalog[N] {
  const view = (path: string[]): unknown => {
    const shape: unknown = path.reduce<any>((o, k) => o?.[k], en);
    if (typeof shape === "string" || isPlural(shape)) return lookup(active, path, shape) ?? shape;
    if (!shape || typeof shape !== "object") return undefined;
    return new Proxy(shape, {
      get: (_, k) => (typeof k === "string" && Object.hasOwn(shape, k) ? view([...path, k]) : undefined),
    });
  };
  return view([ns]) as Catalog[N];
}

/** `msg` with `{name}` filled from `vars` (numbers in the current language's digits); a Plural picks its form by `vars.n`. */
export function fmt(msg: string | Plural, vars: Vars = {}): string {
  const text = typeof msg === "string" ? msg : (msg[new Intl.PluralRules(locale).select(Number(vars.n ?? 0))] ?? msg.other);
  return text.replace(/\{(\w+)\}/g, (all, k: string) => {
    const v = vars[k];
    return v === undefined ? all : typeof v === "number" ? num(v) : v;
  });
}

/** A number as the current language writes it (`4.5`, `4,5`, `٤٫٥`), with exactly `digits` decimals. */
export const num = (n: number, digits = 0) =>
  n.toLocaleString(locale, { minimumFractionDigits: digits, maximumFractionDigits: digits });

const UNIT = { kilobyte: 1e3, megabyte: 1e6, gigabyte: 1e9 };

/** `n` bytes in `unit` (`3.4 MB`, `3,4 Mo`): one decimal under 10, none above. */
export function bytes(n: number, unit: keyof typeof UNIT) {
  const v = n / UNIT[unit];
  const digits = v < 10 && unit !== "kilobyte" ? 1 : 0;
  return new Intl.NumberFormat(locale, { style: "unit", unit, unitDisplay: "short", minimumFractionDigits: digits, maximumFractionDigits: digits }).format(v);
}

/** `12 s ago`, `4 min ago`, `3 h ago`, `2 d ago`, `s` seconds back, in the current language. */
export function ago(s: number) {
  const rtf = new Intl.RelativeTimeFormat(locale, { style: "narrow" });
  if (s < 60) return rtf.format(-s, "second");
  if (s < 3600) return rtf.format(-Math.floor(s / 60), "minute");
  return s < 86400 ? rtf.format(-Math.floor(s / 3600), "hour") : rtf.format(-Math.floor(s / 86400), "day");
}
