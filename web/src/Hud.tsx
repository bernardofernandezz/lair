import { useEffect, useState } from "react";
import type { Api, Cost, ModelInfo, Status } from "./api";
import { fmt, messages } from "./i18n";
import { displayName, speedLabel } from "./models";
import type { AgentMode } from "./agent/ModeSwitch";

const T = messages("hud");
const K = messages("tasks");

/** How often the shell asks the server; the server reads its hardware at most every 2 s anyway. */
const POLL_MS = 5000;

/** This node's live status (`/lair/v1/status`), polled while the window is visible; null until the first answer. */
export function useStatus(api: Api): Status | null {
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
  return st;
}

type Props = {
  st: Status | null;
  /** The model the chat runs on: the one that answered last, else the one picked. */
  model: ModelInfo | undefined;
  /** Speed of the last reply; 0 before one. */
  tps: number;
  busy: boolean;
  /** Code mode: tools ask before they run, inside the sandbox. */
  agent: boolean;
  /** How the agent works in Code mode: plan, agent (asks) or auto. */
  agentMode?: AgentMode;
  /** Share of the context window the last reply used, 0–100; 0 before one. */
  context: number;
  /** Absent when there is nothing to retry. */
  onEscalate?: () => void;
  onPrivacy: () => void;
};

/** The status line under the composer: model@machine, memory, GPU layers, speed, context used, peers, approval
 *  mode, cost and offline state when known, and the egress meter. Parts that say least drop first on narrow screens. */
export function Hud({ st, model, tps, busy, agent, agentMode, context, onEscalate, onPrivacy }: Props) {
  if (!st) return null;
  const peer = model?.node;
  // Memory and layers are this machine's, so only shown when the model runs here.
  const loaded = peer ? undefined : st.loaded.find((l) => l.id === model?.id);
  const speed = speedLabel(tps || model?.tps, tps > 0 || model?.measured);
  return (
    <div className="hud" role="status" aria-label={T.hud}>
      <span className="hud-seg hud-model" title={model ? `${model.id}@${peer ?? st.node}` : undefined}>
        {model ? `${model.cloud ? "☁ " : ""}${displayName(model)}@${peer ?? st.node}` : `◆ ${st.node}`}
      </span>
      {!peer && st.memory && <span className="hud-seg is-low">{st.memory}</span>}
      {loaded && <span className="hud-seg is-low">{fmt(T.layers, { gpu: loaded.gpu_layers, total: loaded.layers })}</span>}
      {speed && <span className="hud-seg">{speed}</span>}
      {(st.context ?? context) > 0 && <span className="hud-seg">{fmt(T.context, { pct: Math.round(st.context ?? context) })}</span>}
      {st.peers > 0 && <span className="hud-seg is-low">⇄ {fmt(T.peers, { n: st.peers })}</span>}
      {st.verify && (
        <span className="hud-seg is-low" title={fmt(T.verifyHint, { cmd: st.verify })}>
          ✓ {T.verify}
        </span>
      )}
      <span className="hud-seg is-low" title={agent && st.sandbox ? fmt(T.sandbox, { mode: st.sandbox }) : undefined}>
        {!agent ? T.chat : agentMode === "plan" ? K.hudPlan : agentMode === "auto" ? K.hudAuto : T.ask}
      </span>
      {st.cost && st.cost.cloud_tokens > 0 && (
        <span className="hud-seg" title={costHint(st.cost)}>
          {dollars(st.cost.cloud_usd)}
        </span>
      )}
      <span className="tools-gap" />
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

/** `$0.42`; under a cent shows as such rather than as nothing. */
export const dollars = (usd: number) => (usd > 0 && usd < 0.01 ? "<$0.01" : `$${usd.toFixed(2)}`);

/** The cost segment's tooltip: what cloud models cost, and what the local tokens would have. */
const costHint = (c: Cost) =>
  fmt(T.costHint, { cloud: dollars(c.cloud_usd), local: dollars(c.local_usd), tokens: c.local_tokens, ref: c.reference });
