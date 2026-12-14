import { useEffect, useRef } from "react";
import { createRoot } from "react-dom/client";
import { messages } from "./i18n";

const S = messages("skillEditor");

/**
 * Asks before something that can't be taken back; `action` labels the button that does it. `false` on Cancel or Escape.
 * Not the browser's `confirm()`: the macOS app window (WKWebView through wry) has none and answers Cancel without asking.
 */
export function ask(question: string, action: string): Promise<boolean> {
  return new Promise((resolve) => {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const done = (yes: boolean) => {
      root.unmount();
      host.remove();
      resolve(yes);
    };
    root.render(<Question question={question} action={action} done={done} />);
  });
}

export function Question({ question, action, done }: { question: string; action: string; done: (yes: boolean) => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    if (!ref.current?.open) ref.current?.showModal();
  }, []);
  return (
    <dialog
      ref={ref}
      className="panel"
      style={{ width: "min(460px, calc(100% - 32px))" }}
      aria-label={question}
      onClose={(e) => done(e.currentTarget.returnValue === "yes")}
    >
      <form method="dialog">
        <p style={{ margin: "0 0 18px", overflowWrap: "anywhere" }}>{question}</p>
        <div className="editor-actions">
          {/* First, so it has the focus: Enter by reflex changes nothing. */}
          <button className="ghost">{S.cancel}</button>
          <button className="solid" value="yes">
            {action}
          </button>
        </div>
      </form>
    </dialog>
  );
}
