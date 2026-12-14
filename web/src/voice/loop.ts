// Where a voice conversation is, as a pure reducer: listening → transcribing → thinking → speaking →
// listening, with asking (an approval waits for a spoken answer) as a branch.

export type Phase = "idle" | "listening" | "transcribing" | "thinking" | "speaking" | "asking";

export type VoiceEvent =
  /** Hands-free mode on, or the push-to-talk key pressed. */
  | { type: "listen" }
  /** Voice off, or a push-to-talk transcript handed to the composer. */
  | { type: "close" }
  /** An utterance ended and goes to the speech model. */
  | { type: "heard" }
  /** The speech model answered; `sent` when the words went out as a turn or an approval answer. */
  | { type: "transcript"; sent: boolean }
  /** A tool call waits for approval and voice may answer it. */
  | { type: "ask" }
  /** The approval was answered on screen. */
  | { type: "answered" }
  /** The first sentence of the answer is playing. */
  | { type: "speak" }
  /** The turn ended (`playing`: sentences are still being spoken) or playback drained. */
  | { type: "done"; playing: boolean }
  /** The user started talking over lair. */
  | { type: "interrupt" };

/** The next phase. Hands-free goes back to listening; push-to-talk goes back to idle. */
export function step(phase: Phase, e: VoiceEvent, handsFree: boolean): Phase {
  const rest: Phase = handsFree ? "listening" : "idle";
  switch (e.type) {
    case "listen":
      return "listening";
    case "close":
      return "idle";
    case "heard":
      return phase === "listening" || phase === "asking" ? "transcribing" : phase;
    case "transcript":
      if (phase !== "transcribing") return phase;
      return e.sent ? "thinking" : rest;
    case "ask":
      return phase === "idle" ? phase : "asking";
    case "answered":
      return phase === "asking" ? "thinking" : phase;
    case "speak":
      return phase === "thinking" || phase === "speaking" ? "speaking" : phase;
    case "done":
      if (e.playing) return phase === "thinking" ? "speaking" : phase;
      return phase === "thinking" || phase === "speaking" ? rest : phase;
    case "interrupt":
      return phase === "speaking" || phase === "thinking" ? "listening" : phase;
  }
}
