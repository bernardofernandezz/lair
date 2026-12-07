import { expect, test } from "bun:test";
import { computePickerLayout } from "./pickerLayout";

test("standard 1280x720 empty hero opens above and fits below the 52px topbar with zero clipping", () => {
  const trigger = { top: 480, bottom: 512 };
  const layout = computePickerLayout(trigger, 720);
  expect(layout).toEqual({ placement: "above", maxHeight: 406 });
  // Panel top edge: trigger.top - gap(10) - maxHeight must stay below topbar(52) + margin(12)
  expect(trigger.top - 10 - layout.maxHeight).toBeGreaterThanOrEqual(52 + 12);
});

test("short 1280x560 viewport clamps cleanly to exact available height above topbar", () => {
  const trigger = { top: 420, bottom: 452 };
  const spaceAbove = Math.floor(trigger.top - 52 - 10 - 12);
  const layout = computePickerLayout(trigger, 560);
  expect(layout).toEqual({ placement: "above", maxHeight: spaceAbove });
  expect(layout.maxHeight).toBeLessThanOrEqual(spaceAbove);
  expect(trigger.top - 10 - layout.maxHeight).toBeGreaterThanOrEqual(52 + 12);

  // Even when spaceAbove < 240, stays above if spaceBelow is smaller and never exceeds spaceAbove
  const tighter = { top: 300, bottom: 332 };
  const tightAbove = Math.floor(tighter.top - 52 - 10 - 12);
  const tightLayout = computePickerLayout(tighter, 560);
  expect(tightLayout).toEqual({ placement: "above", maxHeight: tightAbove });
  expect(tightLayout.maxHeight).toBeLessThanOrEqual(tightAbove);
});

test("trigger near top of viewport flips to below with exact available height", () => {
  // Uncapped available space below (spaceBelow = 600 - 140 - 10 - 12 = 438)
  const trigger = { top: 90, bottom: 140 };
  const layout = computePickerLayout(trigger, 600);
  expect(layout).toEqual({ placement: "below", maxHeight: 438 });
  expect(trigger.bottom + 10 + layout.maxHeight).toBeLessThanOrEqual(600 - 12);

  // Shorter chip at top = 90 where spaceBelow (456) exceeds the 440px cap
  const compactTrigger = { top: 90, bottom: 122 };
  const capped = computePickerLayout(compactTrigger, 600);
  expect(capped).toEqual({ placement: "below", maxHeight: 440 });
  expect(compactTrigger.bottom + 10 + capped.maxHeight).toBeLessThanOrEqual(600 - 12);
});

test("tall desktop viewport caps maxHeight at 440px", () => {
  expect(computePickerLayout({ top: 820, bottom: 852 }, 900)).toEqual({
    placement: "above",
    maxHeight: 440,
  });
  expect(computePickerLayout({ top: 80, bottom: 112 }, 900)).toEqual({
    placement: "below",
    maxHeight: 440,
  });
});

test("ultra-tiny 300px viewport never exceeds available space", () => {
  // Above is larger, still below 160px: must not force 160px and clip the topbar
  const lowTrigger = { top: 220, bottom: 252 };
  const lowLayout = computePickerLayout(lowTrigger, 300);
  expect(lowLayout).toEqual({ placement: "above", maxHeight: 146 });
  expect(lowTrigger.top - 10 - lowLayout.maxHeight).toBeGreaterThanOrEqual(52 + 12);

  // Below is larger, still below 160px: must not overflow the bottom edge
  const highTrigger = { top: 110, bottom: 142 };
  const highLayout = computePickerLayout(highTrigger, 300);
  expect(highLayout).toEqual({ placement: "below", maxHeight: 136 });
  expect(highTrigger.bottom + 10 + highLayout.maxHeight).toBeLessThanOrEqual(300 - 12);

  // Zero available space on both sides clamps cleanly to 0
  expect(computePickerLayout({ top: 55, bottom: 290 }, 300)).toEqual({
    placement: "above",
    maxHeight: 0,
  });
});

test("prefers above at the 240px boundary, flips at 239px, floors fractions, and honors custom metrics", () => {
  // Exactly 240px above: keeps above even when below has more room
  expect(computePickerLayout({ top: 314, bottom: 346 }, 800)).toEqual({
    placement: "above",
    maxHeight: 240,
  });
  // 239px above with more room below: flips below
  expect(computePickerLayout({ top: 313, bottom: 345 }, 800)).toEqual({
    placement: "below",
    maxHeight: 433,
  });
  // Tie below 240px prefers above
  expect(computePickerLayout({ top: 274, bottom: 300 }, 522)).toEqual({
    placement: "above",
    maxHeight: 200,
  });
  // Fractional DOMRect values floor down so we never clip by 1px
  expect(computePickerLayout({ top: 380.7, bottom: 412.4 }, 560)).toEqual({
    placement: "above",
    maxHeight: 306,
  });
  // Custom topbarHeight, gap, margin
  expect(computePickerLayout({ top: 300, bottom: 330 }, 500, 60, 8, 16)).toEqual({
    placement: "above",
    maxHeight: 216,
  });
});
