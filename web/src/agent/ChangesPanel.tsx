import { useState } from "react";
import type { Change } from "../api";
import { diff } from "./diff";
import { ask } from "../ask";
import { DiffView, Stat } from "./DiffView";
import { Modal } from "./Modal";
import { fmt, messages, num } from "../i18n";

const T = messages("diff");

type Props = {
  files: Change[];
  busy: boolean;
  onRevert: (path: string) => Promise<void>;
};

/** Every file this conversation changed with its `+/−` counts; one opens as a combined diff that can be reverted. */
export function ChangesPanel({ files, busy, onRevert }: Props) {
  const [open, setOpen] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const shown = files.find((f) => f.path === open);
  const revert = async (path: string) => {
    if (!(await ask(fmt(T.confirmRevert, { path }), T.revert))) return;
    setError(null);
    onRevert(path).then(() => setOpen(null), (e) => setError((e as Error).message));
  };
  return (
    <div className="ws-edits">
      <p className="ws-head">
        {T.changes}
        {files.length > 0 && <span className="ws-count">{num(files.length)}</span>}
      </p>
      {files.length === 0 ? (
        <p className="ws-muted ws-note">{T.none}</p>
      ) : (
        <ol>
          {files.map((f) => (
            <li key={f.path}>
              <button type="button" className="ws-file" title={f.path} onClick={() => setOpen(f.path)}>
                <code>{f.path}</code>
                {f.binary ? <span className="hint">{T.binaryShort}</span> : <Stat hunks={diff(f.before, f.after)} />}
              </button>
            </li>
          ))}
        </ol>
      )}
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {shown && (
        <Modal title={shown.path} onClose={() => setOpen(null)}>
          {shown.binary ? <p className="hint">{T.binary}</p> : <DiffView hunks={diff(shown.before, shown.after)} />}
          <div className="tool-actions">
            <button type="button" className="ghost" disabled={busy} onClick={() => revert(shown.path)}>
              ↶ {T.revert}
            </button>
          </div>
        </Modal>
      )}
    </div>
  );
}
