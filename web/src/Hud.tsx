import { useEffect, useState } from "react";
import type { Api, Edit, ModelInfo, Status } from "./api";
import { ago, fmt, messages } from "./i18n";
import { speedLabel } from "./models";

const T = messages("hud");

/** How often the HUD asks the server; the server reads its hardware at most every 2 s anyway. */
const POLL_MS = 5000;

type Props = {
  api: Api;
  /** The model the chat runs on: the one that answered last, else the one picked. */
  model: ModelInfo | undefined;
  /** Speed of the last reply; 0 before one. */
  tps: number;
  edits: Edit[];
  busy: boolean;
  onUndo: (n: number) => void;
  /** Absent when there is nothing to retry. */
  onEscalate?: () => void;
  onPrivacy: () => void;
};

/** The live strip under the composer: where the model runs, memory, GPU layers, speed, peers, the file edits
 *  that can be undone, and the egress meter. Parts that say least drop first on narrow screens. */
export function Hud({ api, model, tps, edits, busy, onUndo, onEscalate, onPrivacy }: Props) {
  const [st, setSt] = useState<Status | null>(null);
  useEffect(() => {
    let live = true;
    const tick = () => {
      if (document.visibilityState === "visible") api.status().then((s) => live && setSt(s), () => {});
    };
    tick();
    const timer = setInterval(tick, POLL_MS);
    return () => {
      live = false;
      clearInterval(timer);
    };
  }, [api]);
  if (!st) return null;
  const peer = model?.node;
  // Memory and layers are this machine's, so only shown when the model runs here.
  const loaded = peer ? undefined : st.loaded.find((l) => l.id === model?.id);
  const speed = speedLabel(tps || model?.tps, tps > 0 || model?.measured);
  return (
    <div className="hud" role="status" aria-label={T.hud}>
      <span className="hud-seg">{peer ? `⇢ ${peer}` : `◆ ${st.node}`}</span>
      {!peer && st.memory && <span className="hud-seg is-low">{st.memory}</span>}
      {loaded && <span className="hud-seg is-low">{fmt(T.layers, { gpu: loaded.gpu_layers, total: loaded.layers })}</span>}
      {speed && <span className="hud-seg">{speed}</span>}
      {st.peers > 0 && <span className="hud-seg is-low">⇄ {fmt(T.peers, { n: st.peers })}</span>}
      {st.verify && (
        <span className="hud-seg is-low" title={fmt(T.verifyHint, { cmd: st.verify })}>
          ✓ {T.verify}
        </span>
      )}
      <span className="tools-gap" />
      {edits.length > 0 && <Timeline edits={edits} busy={busy} onUndo={onUndo} />}
      {onEscalate && (
        <button type="button" className="hud-btn" title={T.escalateHint} disabled={busy} onClick={onEscalate}>
          ⇡ {T.escalate}
        </button>
      )}
      <button type="button" className={`hud-btn hud-egress${st.egress.left ? " is-left" : ""}`} title={T.privacy} onClick={onPrivacy}>
        {st.egress.badge}
      </button>
    </div>
  );
}

/** `/timeline` and `/undo N`: the edits newest first, each able to undo back to itself. */
function Timeline({ edits, busy, onUndo }: { edits: Edit[]; busy: boolean; onUndo: (n: number) => void }) {
  const newest = [...edits].reverse();
  return (
    <details className="hud-pop">
      <summary className="hud-btn">↶ {fmt(T.edits, { n: edits.length })}</summary>
      <div className="hud-panel" aria-label={T.timeline}>
        <ol>
          {newest.map((e, i) => (
            <li key={e.call}>
              <code title={e.path}>{e.path}</code>
              <span className="hint">
                {e.tool} · {e.lines >= 0 ? "+" : ""}
                {e.lines} · {ago(e.ago)}
              </span>
              <button type="button" className="ghost" disabled={busy} title={i === 0 ? T.undoHintOne : fmt(T.undoHint, { n: i })} onClick={() => onUndo(i + 1)}>
                {T.undoTo}
              </button>
            </li>
          ))}
        </ol>
        <p className="hint">{T.cantUndo}</p>
      </div>
    </details>
  );
}
