import { defineConfig } from "astro/config";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { LOCALES } from "./src/i18n/locales.ts";

// Published on GitHub Pages under /lair (.github/workflows/site.yml). With a custom domain, drop `base`.
// English at /lair/, every other language at /lair/<path>/ (src/i18n/README.md).
const base = "/lair";

// Rewrite the build's "/lair/..." URLs as relative ones, so dist/ also renders when served from its root or a file viewer.
const relativeUrls = {
  name: "relative-urls",
  hooks: {
    "astro:build:done": ({ dir }) => {
      const root = fileURLToPath(dir);
      for (const file of readdirSync(root, { recursive: true })) {
        const depth = file.split("/").length - 1;
        if (file.endsWith(".html")) {
          const up = "../".repeat(depth) || "./";
          edit(root + file, (s) => s.replaceAll(`="${base}/`, `="${up}`));
        } else if (file.endsWith(".css")) {
          edit(root + file, (s) => s.replaceAll(`url(${base}/`, `url(${"../".repeat(depth)}`));
        }
      }
    },
  },
};
const edit = (path, fn) => writeFileSync(path, fn(readFileSync(path, "utf8")));

export default defineConfig({
  site: "https://bernardofernandezz.github.io",
  base,
  integrations: [relativeUrls],
  i18n: {
    locales: LOCALES.map((l) => l.path),
    defaultLocale: "en",
    routing: { prefixDefaultLocale: false },
  },
});
