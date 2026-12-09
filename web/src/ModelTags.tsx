import type { ReactNode } from "react";
import { messages } from "./i18n";
import { gb, quantLabel, speedHint, speedLabel } from "./models";

const T = messages("modelTags");

type Props = {
  /** The model's or file's name, for a quantization the GGUF doesn't state. */
  name: string;
  quant?: string;
  size?: number;
  tps?: number;
  measured?: boolean;
  thinks?: boolean;
  vision?: boolean;
  loaded?: boolean;
  embedding?: boolean;
  /** Tags about where it can come from, after its size. */
  children?: ReactNode;
};

/** A model's tags: quantization, size, speed and what it can do. */
export function ModelTags({ name, quant, size, tps, measured, thinks, vision, loaded, embedding, children }: Props) {
  const q = quantLabel(name, quant);
  const speed = speedLabel(tps, measured);
  return (
    <span className="option-meta">
      {q && <span className="tag">{q}</span>}
      {size ? <span className="tag">{gb(size)}</span> : null}
      {children}
      {speed && (
        <span className="tag" title={speedHint(measured)}>
          {speed}
        </span>
      )}
      {embedding && <span className="tag">{T.embeds}</span>}
      {thinks && <span className="tag">{T.thinks}</span>}
      {vision && <span className="tag">{T.vision}</span>}
      {loaded && <span className="tag is-on">{T.loaded}</span>}
    </span>
  );
}
