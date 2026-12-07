/** Brand & semantic palette for lair's anodized basalt instrument aesthetic.
 *  One locked brand accent (`ember`) plus three strictly semantic status hues. */
export const BRAND = {
  ember: "#e05a2b",
  sage: "#4a9e6f",
  amber: "#d49b38",
  crimson: "#d45247",
} as const;

/** A colour as a GLSL `vec3` literal. */
export function vec3(hex: string): string {
  const [r, g, b] = [1, 3, 5].map((i) => (parseInt(hex.slice(i, i + 2), 16) / 255).toFixed(3));
  return `vec3(${r}, ${g}, ${b})`;
}

/** Exposes the brand and semantic hues to the stylesheet. */
export function paintTokens(root: HTMLElement) {
  for (const [name, hex] of Object.entries(BRAND)) root.style.setProperty(`--${name}`, hex);
}
