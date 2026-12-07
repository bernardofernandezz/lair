export type PickerLayout = { placement: "above" | "below"; maxHeight: number };

const PREFER_ABOVE_MIN = 240;
const MIN_COMFORTABLE_HEIGHT = 160;
const MAX_PANEL_HEIGHT = 440;

/**
 * Compute placement and max-height for the model picker popover so it never
 * clips behind the topbar or past the bottom edge of the viewport.
 */
export function computePickerLayout(
  trigger: { top: number; bottom: number },
  viewportHeight: number,
  topbarHeight = 52,
  gap = 10,
  margin = 12,
): PickerLayout {
  const spaceAbove = Math.max(0, Math.floor(trigger.top - topbarHeight - gap - margin));
  const spaceBelow = Math.max(0, Math.floor(viewportHeight - trigger.bottom - gap - margin));
  const placement: PickerLayout["placement"] =
    spaceAbove < PREFER_ABOVE_MIN && spaceBelow > spaceAbove ? "below" : "above";
  const chosenSpace = placement === "below" ? spaceBelow : spaceAbove;
  const maxHeight =
    chosenSpace < MIN_COMFORTABLE_HEIGHT
      ? Math.min(MAX_PANEL_HEIGHT, chosenSpace)
      : Math.min(MAX_PANEL_HEIGHT, Math.max(MIN_COMFORTABLE_HEIGHT, chosenSpace));
  return { placement, maxHeight };
}
