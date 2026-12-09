import { useState } from "react";
import type { Change, Edit, WorkspaceInfo } from "../api";
import { ChangesPanel } from "./ChangesPanel";
import { ago, fmt, messages, num } from "../i18n";

const T = messages("code");
const H = messages("hud");

/** The last part of a path, whichever separator it uses. */
export const folderOf = (path: string) => path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;

type Props = {
  ws: WorkspaceInfo | null;
  edits: Edit[];
  busy: boolean;
  onUndo: (n: number) => void;
  /** Files this chat changed, before and now. */
  files: Change[];
  onRevert: (path: string) => Promise<void>;
  /** Narrow panels show the card only when asked. */
  open: boolean;
};

/** Code mode's project card: the workspace folder, its git branch and uncommitted changes, and the agent's
 *  file edits in this chat, each able to undo back to itself (`/timeline`, `/undo N`). */
export function WorkspaceCard({ ws, edits, busy, onUndo, files, onRevert, open }: Props) {
  const [copied, setCopied] = useState(false);
  if (!ws) return null;
  const copy = () =>
    navigator.clipboard?.writeText(ws.path).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    }, () => {});
  const newest = [...edits].reverse();
  return (
    <aside id="ws-card" className={`ws-card${open ? " is-open" : ""}`} aria-label={T.workspace}>
      <div className="ws-row">
        <svg viewBox="0 0 24 24" aria-hidden>
          <path d="M3.5 7.5a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v7.5a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z" />
        </svg>
        <span className="ws-folder" title={ws.path}>
          {folderOf(ws.path)}
        </span>
        <button type="button" className="icon-btn ws-copy" aria-label={copied ? T.copied : T.copyPath} title={copied ? T.copied : ws.path} onClick={copy}>
          {copied ? (
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d="M5 12.5l4.5 4.5L19 7.5" />
            </svg>
          ) : (
            <svg viewBox="0 0 24 24" aria-hidden>
              <rect x="8.5" y="8.5" width="11" height="11" rx="2" />
              <path d="M15.5 8.5V6.5a2 2 0 0 0-2-2h-7a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h2" />
            </svg>
          )}
        </button>
      </div>
      {ws.branch !== null && (
        <>
          <div className="ws-row">
            <svg viewBox="0 0 24 24" aria-hidden>
              <circle cx="6.5" cy="5.5" r="2" />
              <circle cx="6.5" cy="18.5" r="2" />
              <circle cx="17.5" cy="7.5" r="2" />
              <path d="M6.5 7.5v9M17.5 9.5c0 4-11 2.5-11 7" />
            </svg>
            <span className="ws-branch">{ws.branch}</span>
          </div>
          <div className="ws-row">
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d="M7 4.5h7l4.5 4.5v10a1.5 1.5 0 0 1-1.5 1.5H7A1.5 1.5 0 0 1 5.5 19V6A1.5 1.5 0 0 1 7 4.5zM12 10v5M9.5 12.5h5" />
            </svg>
            {ws.files > 0 ? (
              <span className="ws-changes" title={fmt(T.diffstat, { n: ws.files, added: ws.added, removed: ws.removed })}>
                <span>{T.changes}</span>
                <span className="ws-stat">
                  <span className="is-add">+{num(ws.added)}</span> <span className="is-del">−{num(ws.removed)}</span>
                </span>
              </span>
            ) : (
              <span className="ws-muted">{T.clean}</span>
            )}
          </div>
        </>
      )}
      <ChangesPanel files={files} busy={busy} onRevert={onRevert} />
      <div className="ws-edits">
        <p className="ws-head">
          {T.edits}
          {edits.length > 0 && <span className="ws-count">{fmt(H.edits, { n: edits.length })}</span>}
        </p>
        {edits.length === 0 ? (
          <p className="ws-muted ws-note">{T.noEdits}</p>
        ) : (
          <>
            <ol aria-label={H.timeline}>
              {newest.map((e, i) => (
                <li key={e.call}>
                  <code title={e.path}>{e.path}</code>
                  <span className="hint">
                    {e.tool} {e.lines >= 0 ? "+" : ""}
                    {e.lines}, {ago(e.ago)}
                  </span>
                  <button type="button" className="ghost" disabled={busy} title={i === 0 ? H.undoHintOne : fmt(H.undoHint, { n: i })} onClick={() => onUndo(i + 1)}>
                    {H.undoTo}
                  </button>
                </li>
              ))}
            </ol>
            <p className="ws-muted ws-note">{H.cantUndo}</p>
          </>
        )}
      </div>
    </aside>
  );
}
