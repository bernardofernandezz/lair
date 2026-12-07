/** Dynamic Hearth Monolith favicon: chamfered housing whose lit core reflects the current turn state.
 *
 * Chat writes state into the shared signal ref; this module watches it cheaply and redraws the
 * 32×32 icon only when the discrete state actually changes. */
import type { OrbSignal } from "./Orb";
import { BRAND } from "./palette";

type CoreState = "idle" | "thinking" | "tool" | "waiting" | "error";

const CORE: Record<CoreState, string> = {
  idle: BRAND.ember,
  thinking: "#f27e4c",
  tool: BRAND.sage,
  waiting: BRAND.amber,
  error: BRAND.crimson,
};

let last: CoreState | null = null;
let link: HTMLLinkElement | null = null;

/** What the shadowed signal means for an icon; bad news outranks an approval, which outranks work. */
function coreState(sig: OrbSignal): CoreState {
  if (sig.error) return "error";
  if (sig.waiting) return "waiting";
  if (sig.tool) return "tool";
  if (sig.thinking) return "thinking";
  return "idle";
}

function draw(state: CoreState): string {
  const c = document.createElement("canvas");
  c.width = c.height = 32;
  const g = c.getContext("2d")!;
  const core = CORE[state];

  // Rounded dark basalt tile.
  g.fillStyle = "#11100e";
  g.beginPath();
  g.roundRect(1, 1, 30, 30, 7);
  g.fill();

  // Chamfered octagon frame in warm bone.
  g.strokeStyle = "#f3efe7";
  g.lineWidth = 2.6;
  g.lineJoin = "round";
  g.beginPath();
  g.moveTo(10, 5);
  g.lineTo(22, 5);
  g.lineTo(27, 10);
  g.lineTo(27, 22);
  g.lineTo(22, 27);
  g.lineTo(10, 27);
  g.lineTo(5, 22);
  g.lineTo(5, 10);
  g.closePath();
  g.stroke();

  // Lit inner core in the active state colour.
  g.fillStyle = core;
  g.beginPath();
  g.roundRect(11.5, 11.5, 9, 9, 2);
  g.fill();

  return c.toDataURL();
}

function show(state: CoreState) {
  if (!link) {
    link = document.querySelector<HTMLLinkElement>('link[rel="icon"]') ?? null;
    if (!link) {
      link = document.createElement("link");
      link.rel = "icon";
      document.head.append(link);
    }
  }
  if (last === state) return;
  last = state;
  link.href = draw(state);
}

/** Watches the shared signal until the page goes away; redraws only on state changes. */
export function watchFavicon(signal: () => OrbSignal | null) {
  const tick = () => {
    const sig = signal();
    if (sig) show(coreState(sig));
  };
  tick();
  const timer = setInterval(tick, 600);
  return () => clearInterval(timer);
}
