import { createContext, useContext, useEffect, useState } from "react";
import type { Change } from "../api";
import type { ToolStep } from "../parts";
import { after, before, diff, stat, type Hunk } from "./diff";
import { fmt, messages } from "../i18n";

const T = messages("diff");

/** How the chat reaches a conversation's changes; absent outside one (nothing to revert yet). */
export type Changes = {
  load: (call: string) => Promise<Change>;
  reject: (call: string, h: Hunk) => Promise<void>;
  /** Bumped whenever files may have changed, so open diffs read again. */
  version: number;
  /** Every file the conversation changed, before its first change and now. */
  files: Change[];
};
export const ChangesContext = createContext<Changes | null>(null);

/** Tools whose cards show what they did to the file as a diff. */
export const FILE_TOOLS = new Set(["write_file", "edit_file"]);

/** Diff lines shown before a long diff folds. */
const FOLD = 24;

type Props = {
  hunks: Hunk[];
  /** Takes the hunk back out of the file; absent when it can't be (a diff rebuilt from the call). */
  onReject?: (h: Hunk) => Promise<void>;
};

/** A unified diff: line numbers, added and removed lines in the semantic hues, per-hunk keep / undo. */
export function DiffView({ hunks, onReject }: Props) {
  const total = hunks.reduce((n, h) => n + h.lines.length, 0);
  const [all, setAll] = useState(total <= FOLD);
  const [done, setDone] = useState<Record<string, "kept" | "rejected" | "busy">>({});
  const [error, setError] = useState<string | null>(null);
  // Read again, the file may hold a hunk that was taken back: only the keeps still stand.
  useEffect(() => setDone((d) => Object.fromEntries(Object.entries(d).filter(([, s]) => s === "kept"))), [hunks]);
  if (hunks.length === 0) return <p className="hint diff-note">{T.same}</p>;
  let budget = all ? Infinity : FOLD;
  return (
    <div className="diff">
      {hunks.map((h) => {
        if (budget <= 0) return null;
        const lines = h.lines.slice(0, budget);
        budget -= lines.length;
        // Not its new line numbers: taking back a hunk above moves them, and this one is still the same.
        const key = `${h.oldStart}:${h.lines.map((l) => l.kind + l.text).join("\n")}`;
        const state = done[key];
        const mark = (s: "kept" | "rejected" | "busy" | undefined) => setDone((d) => ({ ...d, [key]: s! }));
        return (
          <div key={key} className={`diff-hunk${state === "rejected" ? " is-rejected" : ""}`}>
            <div className="diff-head">
              <code>
                @@ −{h.oldStart + 1} +{h.newStart + 1} @@
              </code>
              {onReject &&
                (state === "kept" || state === "rejected" ? (
                  <span className="hint">{state === "kept" ? T.kept : T.rejected}</span>
                ) : (
                  <span className="diff-actions">
                    <button type="button" className="ghost" disabled={state === "busy"} onClick={() => mark("kept")}>
                      {T.keep}
                    </button>
                    <button
                      type="button"
                      className="ghost"
                      disabled={state === "busy"}
                      onClick={() => {
                        mark("busy");
                        setError(null);
                        onReject(h).then(
                          () => mark("rejected"),
                          (e) => {
                            mark(undefined);
                            setError((e as Error).message);
                          },
                        );
                      }}
                    >
                      {T.reject}
                    </button>
                  </span>
                ))}
            </div>
            <pre className="diff-body">
              {lines.map((l, i) => (
                <span key={i} className={`diff-line${l.kind === "+" ? " is-add" : l.kind === "-" ? " is-del" : ""}`}>
                  <span className="diff-n" aria-hidden>
                    {l.old ?? ""}
                  </span>
                  <span className="diff-n" aria-hidden>
                    {l.new ?? ""}
                  </span>
                  <span className="diff-sign">{l.kind}</span>
                  {l.text || " "}
                  {"\n"}
                </span>
              ))}
            </pre>
          </div>
        );
      })}
      {total > FOLD && (
        <button type="button" className="ghost diff-more" onClick={() => setAll((a) => !a)}>
          {all ? T.fold : fmt(T.showAll, { n: total })}
        </button>
      )}
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}

/** `+3 −1`, in the semantic hues. */
export function Stat({ hunks }: { hunks: Hunk[] }) {
  const { added, removed } = stat(hunks);
  return (
    <span className="ws-stat">
      <span className="is-add">+{added}</span> <span className="is-del">−{removed}</span>
    </span>
  );
}

/** What a finished file tool did, as a diff: from lair's snapshot when it has one (then hunks can be taken
 *  back), else rebuilt from the call's own arguments. */
export function FileDiff({ step }: { step: ToolStep }) {
  const ctx = useContext(ChangesContext);
  const [change, setChange] = useState<{ hunks: Hunk[]; live: boolean; binary?: boolean } | null>(null);
  const version = ctx?.version ?? 0;
  useEffect(() => {
    let live = true;
    const fallback = () => {
      const a = step.arguments;
      const text = (k: string) => (typeof a[k] === "string" ? (a[k] as string) : "");
      const hunks = step.name === "edit_file" ? diff(text("find"), text("replace")) : diff(null, text("content"));
      if (live) setChange({ hunks, live: false });
    };
    if (!ctx) return fallback();
    ctx.load(step.id).then(
      (c) => live && setChange({ hunks: c.binary ? [] : diff(c.before, c.after), live: true, binary: c.binary }),
      fallback,
    );
    return () => void (live = false);
    // The loader changes with the conversation, which remounts the chat anyway.
  }, [step.id, step.status, version]);
  if (!change) return null;
  if (change.binary) return <p className="hint diff-note">{T.binary}</p>;
  return (
    <>
      <DiffView hunks={change.hunks} onReject={change.live && ctx ? (h) => ctx.reject(step.id, h) : undefined} />
      {!change.live && <p className="hint diff-note">{T.fromCall}</p>}
    </>
  );
}

/** The hunk as the reject route takes it. */
export const rejection = (call: string, h: Hunk) => ({ call, before: before(h), after: after(h), line: h.newStart });
