import { useState } from "react";
import type { Api } from "../api";
import { folderOf } from "./WorkspaceCard";
import { Modal } from "./Modal";
import { messages } from "../i18n";

const T = messages("folder");

type Props = {
  api: Api;
  /** Folders opened before, most recent first. */
  recent: string[];
  onPick: (path: string) => void;
  onClose: () => void;
};

/** Opens a project folder for Code mode: the system's folder dialog when this machine has one, a typed path
 *  (checked by the server) otherwise, and the folders opened before. */
export function FolderPicker({ api, recent, onPick, onClose }: Props) {
  const [path, setPath] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [noDialog, setNoDialog] = useState(false);

  /** The server checks the folder exists before it is used. */
  const open = async (p: string) => {
    setBusy(true);
    setError(null);
    try {
      onPick((await api.workspace({ path: p })).path);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const browse = async () => {
    setBusy(true);
    setError(null);
    try {
      const { path: picked } = await api.pickFolder();
      setBusy(false);
      if (picked) await open(picked);
    } catch {
      setBusy(false);
      setNoDialog(true);
    }
  };

  return (
    <Modal title={T.title} onClose={onClose}>
      <div className="folder-picker">
        {!noDialog && (
          <button type="button" className="solid" disabled={busy} onClick={browse}>
            {T.browse}
          </button>
        )}
        <form
          className="folder-path"
          onSubmit={(e) => {
            e.preventDefault();
            if (path.trim()) open(path.trim());
          }}
        >
          <label htmlFor="folder-path">{noDialog ? T.typeNoDialog : T.type}</label>
          <div className="folder-row">
            <span className="field">
              <input
              id="folder-path"
              value={path}
              autoFocus={noDialog}
              spellCheck={false}
              placeholder={T.placeholder}
              aria-invalid={!!error}
              aria-describedby={error ? "folder-error" : undefined}
              onChange={(e) => setPath(e.target.value)}
              />
            </span>
            <button type="submit" className="ghost" disabled={busy || !path.trim()}>
              {T.open}
            </button>
          </div>
          {error && (
            <p id="folder-error" className="error" role="alert">
              {error}
            </p>
          )}
        </form>
        {recent.length > 0 && (
          <>
            <p className="ws-head">{T.recent}</p>
            <ul className="folder-recent">
              {recent.map((r) => (
                <li key={r}>
                  <button type="button" className="ws-file" title={r} disabled={busy} onClick={() => open(r)}>
                    <span className="folder-name">{folderOf(r)}</span>
                    <code>{r}</code>
                  </button>
                </li>
              ))}
            </ul>
          </>
        )}
      </div>
    </Modal>
  );
}

/** Folders conversations worked in, most recently updated first, then the last one opened. */
export function recentFolders(conversations: { workspace: string | null; updated: number }[], last: string | null): string[] {
  const seen = [...conversations].sort((a, b) => b.updated - a.updated).flatMap((c) => (c.workspace ? [c.workspace] : []));
  return [...new Set(last ? [last, ...seen] : seen)].slice(0, 8);
}
