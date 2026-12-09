import en, { type Dict } from "./en";
import { LOCALES } from "./locales";

export { LOCALES };

// One dictionary per locale, named after its `path`: pt.ts, ja.ts, …
const files = import.meta.glob<{ default: Dict }>(["./*.ts", "!./index.ts", "!./locales.ts"], { eager: true });
const dicts: Record<string, Dict> = Object.fromEntries(Object.entries(files).map(([f, m]) => [f.slice(2, -3), m.default]));

/** `{placeholders}` and HTML tags a string uses, so a translation can't drop or rename one. */
const marks = (s: string) => (s.match(/\{\w+\}|<\/?[a-z]+/g) ?? []).sort().join(" ");

/** Where `other` differs in shape from the English `src`: keys, array lengths, placeholders, tags. */
function diff(src: unknown, other: unknown, path: string): string[] {
  if (typeof src === "string")
    return typeof other !== "string" ? [`${path}: expected a string`] : marks(src) !== marks(other) ? [`${path}: expected "${marks(src)}", got "${marks(other)}"`] : [];
  if (Array.isArray(src))
    return Array.isArray(other) && other.length === src.length ? src.flatMap((v, i) => diff(v, other[i], `${path}[${i}]`)) : [`${path}: expected ${src.length} items`];
  if (typeof other !== "object" || other === null || Array.isArray(other)) return [`${path}: expected an object`];
  const a = src as Record<string, unknown>, b = other as Record<string, unknown>;
  return [...new Set([...Object.keys(a), ...Object.keys(b)])].flatMap((k) =>
    !(k in a) ? [`${path}.${k}: not in en.ts`] : !(k in b) ? [`${path}.${k}: missing`] : diff(a[k], b[k], `${path}.${k}`),
  );
}

// Fails the build, so a locale can never ship with missing, extra or broken strings.
const problems = LOCALES.flatMap((l) => (dicts[l.path] ? diff(en, dicts[l.path], l.path) : [`${l.path}: no ${l.path}.ts`]));
if (problems.length) throw new Error(`i18n dictionaries are out of sync with en.ts:\n  ${problems.join("\n  ")}`);

/** The locale for a page (`Astro.currentLocale`), English when unknown. `t` holds its strings. */
export function locale(path: string | undefined) {
  const l = LOCALES.find((x) => x.path === path) ?? LOCALES[0];
  return { ...l, dir: l.dir ?? "ltr", t: dicts[l.path] };
}
