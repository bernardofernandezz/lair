import { useEffect, useRef, type ReactNode } from "react";
import { messages } from "../i18n";

const S = messages("settings");

/** A modal dialog, open while mounted; Escape and the close button both call `onClose`. */
export function Modal({ title, onClose, children }: { title: string; onClose: () => void; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const d = ref.current;
    if (d && !d.open) d.showModal();
  }, []);
  return (
    <dialog ref={ref} className="panel code-modal" onClose={onClose} aria-label={title}>
      <header className="panel-head">
        <h2 className="code-modal-title">{title}</h2>
        <button type="button" className="ghost" onClick={onClose}>
          {S.close}
        </button>
      </header>
      {children}
    </dialog>
  );
}
