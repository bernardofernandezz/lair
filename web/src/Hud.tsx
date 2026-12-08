import { useEffect, useState } from "react";
import type { Api, Edit, ModelInfo, Status } from "./api";
import { pick } from "./i18n";
import { speedLabel } from "./models";

const T = pick({
  en: {
    hud: "Where this chat runs",
    layers: (g: number, n: number) => `${g}/${n} GPU layers`,
    peers: (n: number) => `${n} ${n === 1 ? "peer" : "peers"}`,
    verify: "verify",
    verifyHint: (c: string) => `After the agent changes files it runs: ${c}`,
    edits: (n: number) => `${n} ${n === 1 ? "edit" : "edits"}`,
    timeline: "File edits the agent made in this chat, newest first",
    undoTo: "Undo to here",
    undoHint: (n: number) => (n === 1 ? "Reverts this edit" : `Reverts this edit and the ${n - 1} after it`),
    cantUndo: "What run_command did can't be undone.",
    escalate: "Bigger model",
    escalateHint: "Retry the last prompt on the largest model available, here or on a peer",
    privacy: "What left this machine; open Privacy",
  },
  pt: {
    hud: "Onde esta conversa roda",
    layers: (g: number, n: number) => `${g}/${n} camadas na GPU`,
    peers: (n: number) => `${n} ${n === 1 ? "peer" : "peers"}`,
    verify: "verificar",
    verifyHint: (c: string) => `Depois que o agente muda arquivos, roda: ${c}`,
    edits: (n: number) => `${n} ${n === 1 ? "edição" : "edições"}`,
    timeline: "Edições de arquivos que o agente fez nesta conversa, da mais nova à mais antiga",
    undoTo: "Desfazer até aqui",
    undoHint: (n: number) => (n === 1 ? "Reverte esta edição" : `Reverte esta edição e as ${n - 1} depois dela`),
    cantUndo: "O que o run_command fez não dá para desfazer.",
    escalate: "Modelo maior",
    escalateHint: "Tenta a última pergunta de novo no maior modelo disponível, aqui ou num peer",
    privacy: "O que saiu desta máquina; abre Privacidade",
  },
});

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
      {loaded && <span className="hud-seg is-low">{T.layers(loaded.gpu_layers, loaded.layers)}</span>}
      {speed && <span className="hud-seg">{speed}</span>}
      {st.peers > 0 && <span className="hud-seg is-low">⇄ {T.peers(st.peers)}</span>}
      {st.verify && (
        <span className="hud-seg is-low" title={T.verifyHint(st.verify)}>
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

/** `12s`, `4m`, `3h`. */
export const ago = (s: number) => (s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m` : `${Math.floor(s / 3600)}h`);

/** `/timeline` and `/undo N`: the edits newest first, each able to undo back to itself. */
function Timeline({ edits, busy, onUndo }: { edits: Edit[]; busy: boolean; onUndo: (n: number) => void }) {
  const newest = [...edits].reverse();
  return (
    <details className="hud-pop">
      <summary className="hud-btn">↶ {T.edits(edits.length)}</summary>
      <div className="hud-panel" aria-label={T.timeline}>
        <ol>
          {newest.map((e, i) => (
            <li key={e.call}>
              <code title={e.path}>{e.path}</code>
              <span className="hint">
                {e.tool} · {e.lines >= 0 ? "+" : ""}
                {e.lines} · {ago(e.ago)}
              </span>
              <button type="button" className="ghost" disabled={busy} title={T.undoHint(i + 1)} onClick={() => onUndo(i + 1)}>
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
