/** Brand & semantic hues for surfaces that are always dark (the orb, the favicon tile).
 *  Canonical tokens live in docs/brand.md; the stylesheet carries the light/dark pairs. */
export const BRAND = {
  indigo: "#7c85e0",
  ok: "#40b884",
  warn: "#f2b544",
  danger: "#eb5757",
} as const;

/** A colour as a GLSL `vec3` literal. */
export function vec3(hex: string): string {
  const [r, g, b] = [1, 3, 5].map((i) => (parseInt(hex.slice(i, i + 2), 16) / 255).toFixed(3));
  return `vec3(${r}, ${g}, ${b})`;
}
