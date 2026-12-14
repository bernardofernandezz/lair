import type { CSSProperties } from "react";
import { messages } from "../i18n";

const T = messages("tasks");

/** How the agent works in Code mode: plan only looks and proposes, agent asks before acting, auto acts unasked. */
export type AgentMode = "plan" | "agent" | "auto";
export const AGENT_MODES: AgentMode[] = ["plan", "agent", "auto"];
export const isAgentMode = (v: string): v is AgentMode => (AGENT_MODES as string[]).includes(v);

/** Plan, agent or auto, next to the composer: a segmented control whose choice is always visible. */
export function ModeSwitch({ value, onChange, disabled }: { value: AgentMode; onChange: (m: AgentMode) => void; disabled?: boolean }) {
  const hint = { plan: T.planHint, agent: T.agentHint, auto: T.autoHint };
  return (
    <div
      className="segmented agent-mode"
      data-mode={value}
      role="radiogroup"
      aria-label={T.mode}
      aria-disabled={disabled || undefined}
      style={{ "--i": AGENT_MODES.indexOf(value) } as CSSProperties}
    >
      {AGENT_MODES.map((m) => (
        <button key={m} type="button" role="radio" aria-checked={m === value} title={hint[m]} disabled={disabled} onClick={() => onChange(m)}>
          {T[m]}
        </button>
      ))}
    </div>
  );
}
