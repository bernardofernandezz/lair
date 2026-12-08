/** ARIA tabs with roving tabindex and arrow keys. `onSelect` shows whatever the chosen tab controls. */
export function tabs(list: Element, onSelect: (tab: HTMLElement) => void) {
  const btns = [...list.querySelectorAll<HTMLElement>('[role="tab"]')];
  const select = (b: HTMLElement, focus = false) => {
    for (const x of btns) {
      x.setAttribute("aria-selected", String(x === b));
      x.tabIndex = x === b ? 0 : -1;
    }
    if (focus) b.focus();
    onSelect(b);
  };
  btns.forEach((b, i) => {
    b.addEventListener("click", () => select(b));
    b.addEventListener("keydown", (e) => {
      const d = ({ ArrowRight: 1, ArrowLeft: -1 } as Record<string, number>)[e.key];
      if (d) {
        e.preventDefault();
        select(btns[(i + d + btns.length) % btns.length], true);
      }
    });
  });
}

/** Shows the panel named by the tab's aria-controls and hides its siblings. */
export const showControlled = (tab: HTMLElement) => {
  const target = document.getElementById(tab.getAttribute("aria-controls") ?? "");
  if (!target?.parentElement) return;
  target.parentElement.dataset.switched = ""; // panels only animate after a real switch, never on first paint
  for (const p of target.parentElement.querySelectorAll<HTMLElement>(':scope > [role="tabpanel"]')) p.hidden = p !== target;
};
