# Landing page languages

English is the source of truth in `en.ts` and lives at `/lair/`. Every other
language has a dictionary named after its URL segment (`pt.ts` → `/lair/pt/`)
and is listed in `locales.ts`.

`index.ts` compares every dictionary with `en.ts` on each build and fails on a
missing or extra key, a different array length, or a dropped `{placeholder}` or
HTML tag. Nothing ships half-translated.

## Adding a language

1. Add `{ path, lang, name, dir? }` to `locales.ts` (`lang` is the BCP 47 tag
   used by `<html lang>` and hreflang; `dir: "rtl"` for right-to-left scripts).
2. Copy `en.ts` to `<path>.ts`, translate the values, and keep commands, URLs,
   product names and markup untouched.
3. Run `bun run build` in `site/`; the dictionary check names anything that
   still differs from English.

The header language menu, the hreflang links and the "read this page in your
language" hint are generated from `locales.ts`, so no component changes.
