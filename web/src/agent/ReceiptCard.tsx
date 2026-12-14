import { useContext, useState } from "react";
import type { Receipt } from "../api";
import { diff } from "./diff";
import { ChangesContext, DiffView } from "./DiffView";
import { Modal } from "./Modal";
import { fmt, messages } from "../i18n";

const T = messages("receipt");
const D = messages("diff");

/** `$0.0123`: a turn's cloud cost is often a fraction of a cent. */
export const usd = (n: number) => `$${n < 0.01 ? n.toFixed(4) : n.toFixed(2)}`;

/** The collapsed line's totals: files with `+/−`, checks with failures, cost. */
export function totals(r: Receipt): string[] {
  const out: string[] = [];
  if (r.files.length) {
    const added = r.files.reduce((n, f) => n + f.added, 0);
    const removed = r.files.reduce((n, f) => n + f.removed, 0);
    out.push(`${fmt(T.files, { n: r.files.length })} +${added} −${removed}`);
  }
  if (r.checks.length) out.push(fmt(T.checks, { n: r.checks.length }));
  if (r.cost_usd != null) out.push(usd(r.cost_usd));
  return out;
}

/** The last line of a check's output that says something: where runners print what failed. */
export const lastLine = (tail: string) => tail.split("\n").reverse().find((l) => l.trim())?.trim() ?? "";

function Mark({ ok }: { ok: boolean | null }) {
  return (
    <span className={`receipt-mark ${ok === null ? "is-info" : ok ? "is-ok" : "is-bad"}`} aria-hidden>
      {ok === null ? "•" : ok ? "✓" : "✗"}
    </span>
  );
}

/** Under an agent turn's answer: what it changed and ran, and whether the answer's claims rest on it. */
export function ReceiptCard({ receipt: r }: { receipt: Receipt }) {
  const changes = useContext(ChangesContext);
  const [open, setOpen] = useState<string | null>(null);
  const shown = open ? changes?.files.find((f) => f.path === open) : undefined;
  return (
    <div className={`tool receipt is-${r.verdict}`}>
      <details open={r.verdict === "failing" || r.claims.length > 0}>
        <summary>
          <span className="tool-dot" aria-hidden />
          <span className="tool-name">{T.title}</span>
          <span className="receipt-verdict">{T[r.verdict]}</span>
          <span className="tool-subject">{r.why}</span>
          <span className="tool-status">{totals(r).join(" · ")}</span>
        </summary>
        <ul className="receipt-rows">
          {r.files.map((f) => (
            <li key={f.path}>
              <Mark ok={null} />
              <button type="button" className="ws-file" title={f.path} onClick={() => setOpen(f.path)}>
                <code>{f.path}</code>
                <span className="ws-stat">
                  {(f.created || f.deleted) && <span className="hint">{f.created ? T.created : T.deleted} </span>}
                  <span className="is-add">+{f.added}</span> <span className="is-del">−{f.removed}</span>
                </span>
              </button>
            </li>
          ))}
          {r.checks.map((c, i) => (
            <li key={`c${i}`}>
              <Mark ok={c.passed} />
              <span>
                <code>{c.command}</code>{" "}
                <span className="hint">
                  {[c.exit_code == null ? T.noExit : fmt(T.exit, { code: String(c.exit_code) }), c.after && fmt(T.after, { path: c.after }), c.by_lair && T.byLair]
                    .filter(Boolean)
                    .join(" · ")}
                </span>
                {!c.passed && lastLine(c.tail) && <code className="receipt-tail">{lastLine(c.tail)}</code>}
              </span>
            </li>
          ))}
          {r.lsp.map((l) => (
            <li key={`l${l.path}`}>
              <Mark ok={false} />
              <span>
                <code>{l.path}</code> <span className="hint">{fmt(T.lsp, { n: l.errors })}</span>
              </span>
            </li>
          ))}
          {r.servers.map((s, i) => (
            <li key={`s${i}`}>
              <Mark ok={s.answered} />
              <span>
                <code>{s.command}</code>
                {s.port != null && <code> :{s.port}</code>}{" "}
                <span className="hint">{s.answered ? T.answered : s.contacted ? T.noAnswer : T.untouched}</span>
              </span>
            </li>
          ))}
          {r.unrun.length > 0 && (
            <li>
              <Mark ok={false} />
              <span>{fmt(T.unrun, { paths: r.unrun.join(", ") })}</span>
            </li>
          )}
          {r.models.length > 0 && (
            <li>
              <Mark ok={null} />
              <span className="hint">
                {fmt(T.ranOn, { models: r.models.map((m) => `${m.id} (${m.cloud ? T.cloud : T.local})`).join(", ") })}
                {r.cost_usd != null && ` · ${usd(r.cost_usd)}`}
              </span>
            </li>
          )}
          {r.claims.map((c, i) => (
            <li key={`k${i}`} className="receipt-claim">
              <Mark ok={false} />
              <span>{fmt(T.claim, { said: c.said, but: c.but })}</span>
            </li>
          ))}
        </ul>
      </details>
      {open && (
        <Modal title={open} onClose={() => setOpen(null)}>
          {!shown ? (
            <p className="hint">{T.noDiff}</p>
          ) : shown.binary ? (
            <p className="hint">{D.binary}</p>
          ) : (
            <DiffView hunks={diff(shown.before, shown.after)} />
          )}
        </Modal>
      )}
    </div>
  );
}
