# lair brand

One identity across the landing site, the web UI, the TUI and the demo assets:
**cool graphite neutrals, one indigo accent, three semantic hues.** Dark is the default.
Change a value here first, then in each file listed under [Where it lives](#where-it-lives).

## Colors

### Accent (indigo)

| Token | Dark | Light | Use |
|---|---|---|---|
| `accent` | `#7c85e0` | `#4f5bc4` | links, focus rings, selection, primary fills, the emblem core |
| `accent-hover` | `#959ce8` | `#434eb0` | hover on accent fills |
| `accent-ink` | `#08090a` | `#ffffff` | text on an accent fill |
| `accent-dim` | `#5e6ad2` | `#5e6ad2` | the base hue: rings on the site, quote and thinking bars in the TUI |
| `accent-bright` | `#a9b0f0` | — | highlights and prompts on dark terminals |
| `accent-soft` | `#c0c4f4` | — | secondary terminal accent (thinking, chat mode, keywords) |

### Neutrals (graphite)

| Token | Dark | Light | Use |
|---|---|---|---|
| `bg` | `#08090a` | `#f7f7f6` (web) / `#fdfdfe` (site) | page background |
| `rail` / `card` | `#0e0f11` | `#f0f0ef` (web) / `#ffffff` (site) | sidebar, cards |
| `surface` / `card-2` | `#141517` | `#ffffff` (web) / `#f7f7f6` (site) | panels, composer, code blocks |
| `raised` / `muted` | `#1a1b1e` | `#e6e6e5` (web) / `#f0f0ef` (site) | hover, inline code, chips |
| `selection` | `#232427` | — | terminal selection, active rows |
| `rule` | `#34363b` | — | terminal hairlines |
| `line` / `border` | white 8% | ink 10% | hairlines (alpha, so they work on any surface) |
| `line-strong` | white 13% | ink 18% | stronger dividers |
| `faint` | `#5a5e66` | `#70747c` | placeholders, decoration only (not body text) |
| `ink-muted` | `#8a8f98` | `#5c6068` | secondary text |
| `fg-2` | `#d0d6e0` | `#3c4149` | lead text, terminal foreground |
| `ink` / `fg` | `#f7f8f8` | `#131417` | primary text |

Terminals (the site's demo boxes, `demo.tape`) use `#0d0e11` as background in both themes.

### Semantic

| Token | Dark | Light | Use |
|---|---|---|---|
| `ok` | `#40b884` | `#056847` | success, loaded, additions |
| `warn` | `#f2b544` | `#875a08` | approvals, auto mode, warnings |
| `danger` | `#eb5757` | `#c42b2b` | errors, removals, deny |

### Site only

The gold 3D key (`--pro: #fad03e`, `--pro-fg: #2e1e01`, `--pro-base: #b88a06`) is the landing page's
call to action. It is a marketing device: the product UI uses the indigo accent for primary actions.

## Rules

- **One accent.** Indigo is the only brand hue. Green, amber and red mean ok, warn and danger, never decoration.
- **Contrast.** Every text pair above meets WCAG AA (4.5:1) on `bg`, `surface` and `raised`; focus rings
  (`accent`) clear 3:1. On a dark accent fill the text is dark (`accent-ink`); white on `#7c85e0` is only 3.3:1.
- **Emblem.** A chamfered octagon in `ink` around a rounded square core in `accent`
  (`web/src/Brand.tsx`). The favicon and app icon put it on a `#08090a` tile; the live favicon tints the
  core with the semantic hues while a turn runs. The TUI draws the same emblem in half-blocks.
- **Type.** Inter for text, JetBrains Mono (or the system mono) for code. Both are self-hosted.
- **Tokens, not literals.** Web UI code reads CSS variables (`--accent`, `--ink`, …). Old names
  `--ember`, `--sage`, `--amber`, `--crimson` alias `--accent`, `--ok`, `--warn`, `--danger`.

## Where it lives

| Face | File |
|---|---|
| Landing site | `site/src/styles/global.css` (`:root` and `[data-theme="light"]`) |
| Web UI | `web/src/styles.css` (`:root`, dark media query, `[data-theme]`), `web/src/palette.ts` (always-dark hues for the orb and favicon) |
| Emblem | `web/src/Brand.tsx`, `site/src/components/Icons.astro` (`#mark`), `web/src/favicon.ts` |
| App icon / PWA | `web/public/icon.svg`, `site/public/icon.svg`, `web/public/manifest.json`, `web/index.html` (`theme-color`) |
| TUI | `src/tui/theme.rs` (truecolor, dark values) |
| Demo | `scripts/demo.tape` (VHS theme), `docs/assets/demo.svg` |
| Tray icons | `packaging/desktop/windows/lair-tray.ps1`, `packaging/desktop/linux/lair-tray.py` |
