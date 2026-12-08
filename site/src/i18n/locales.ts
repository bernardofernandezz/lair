/** Languages the landing page is built in. `path` is the URL segment (`/lair/<path>/`), `lang` the BCP 47 tag
 *  for `<html lang>` and hreflang, `name` the language in its own words. English is the source and lives at the root. */
export const LOCALES: { path: string; lang: string; name: string; dir?: "rtl" }[] = [
  { path: "en", lang: "en", name: "English" },
  { path: "pt", lang: "pt-BR", name: "Português (Brasil)" },
  { path: "es", lang: "es", name: "Español" },
  { path: "fr", lang: "fr", name: "Français" },
  { path: "de", lang: "de", name: "Deutsch" },
  { path: "zh", lang: "zh-CN", name: "简体中文" },
  { path: "ja", lang: "ja", name: "日本語" },
  { path: "ko", lang: "ko", name: "한국어" },
  { path: "hi", lang: "hi", name: "हिन्दी" },
  { path: "ar", lang: "ar", name: "العربية", dir: "rtl" },
  { path: "ru", lang: "ru", name: "Русский" },
  { path: "id", lang: "id", name: "Bahasa Indonesia" },
  { path: "tr", lang: "tr", name: "Türkçe" },
];
