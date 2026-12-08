# Web UI translations

`en.json` is the source of truth. Every other catalog has exactly its message ids; a message missing at runtime falls back to English, and `i18n.test.ts` fails when a catalog drifts (missing or extra id, dropped `{placeholder}`, missing plural form, markdown backtick).

Messages are strings or plural objects (`{ "one": "{n} model", "other": "{n} models" }`, one key per `Intl.PluralRules` category the language uses). Components read them with `messages("<namespace>")` and fill them with `fmt(msg, { n, ... })` from `../i18n.ts`.

## Adding a language

1. Copy `en.json` to `<code>.json` (a BCP 47 code, e.g. `it`, `pt-PT`) and translate the values. Keep product terms as they are: lair, model names, `model@machine`, API names, keyboard keys.
2. Add the language to `LOCALES` (named in itself) and `LOADERS` in `../i18n.ts`; add it to `RTL` if it is written right to left.
3. `bun test` and `bun run build`.

The non-English catalogs were machine-translated. Native speakers reviewing them are very welcome: open a pull request that edits only the catalog.
