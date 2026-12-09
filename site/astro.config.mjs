import { defineConfig } from "astro/config";
import { LOCALES } from "./src/i18n/locales.ts";

// Published on GitHub Pages under /lair (.github/workflows/site.yml). With a custom domain, drop `base`.
// English at /lair/, every other language at /lair/<path>/ (src/i18n/README.md).
export default defineConfig({
  site: "https://bernardofernandezz.github.io",
  base: "/lair",
  i18n: {
    locales: LOCALES.map((l) => l.path),
    defaultLocale: "en",
    routing: { prefixDefaultLocale: false },
  },
});
