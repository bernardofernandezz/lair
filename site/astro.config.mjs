import { defineConfig } from "astro/config";

// Published on GitHub Pages under /lair (.github/workflows/site.yml). With a custom domain, drop `base`.
export default defineConfig({
  site: "https://bernardofernandezz.github.io",
  base: "/lair",
});
