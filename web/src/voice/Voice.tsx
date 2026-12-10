import { useEffect, useReducer, useRef, useState, type RefObject } from "react";
import type { Api, ToolCall, TurnEvent, VoiceStatus } from "../api";
import { fmt, messages } from "../i18n";
import type { OrbSignal } from "../Orb";
import { load } from "../storage";
import { concat, Endpointer, pcmBytes, rms } from "./audio";
import { Mic, MicError } from "./capture";
import { approval, parseDecision, risky } from "./decide";
import { step, type Phase, type VoiceEvent } from "./loop";
import { orLocal, Player, samples } from "./player";
import { Chunker, speakable } from "./speak";

const T = messages("voice");

/** What a turn asks of the model while voice mode is on; plain text, so any model follows it. */
export const VOICE_STYLE =
  "The user is talking to you by voice and hears your reply read aloud. Answer in short spoken sentences, without " +
  "Markdown, lists or tables. Put code, commands and long output in a code block: it stays on screen and is not read " +
  "aloud. After a long task, say what you did in one sentence.";

/** Per-browser voice preferences, set in Settings → Voice. */
export type VoicePrefs = { engine: "auto" | "model" | "system"; autoSend: boolean; approvals: boolean };

export function loadPrefs(): VoicePrefs {
  const d: VoicePrefs = { engine: "auto", autoSend: false, approvals: false };
  try {
    return { ...d, ...JSON.parse(load("voice") || "{}") };
  } catch {
    return d;
  }
}

/** How the chat tells voice mode what the turn does: answer text, tool calls, the end. */
export type VoiceSink = { event: (e: TurnEvent) => void; end: () => void };

type Props = {
  api: Api;
  /** The UI language: what the user is expected to speak, and what lair answers in. */
  lang: string;
  busy: boolean;
  sink: RefObject<VoiceSink | null>;
  signal: RefObject<OrbSignal>;
  /** Hints for the speech model: the assistant's last reply, and words like the project folder's name. */
  context: () => { last: string; words: string };
  /** A push-to-talk transcript to review in the composer. */
  onDraft: (text: string) => void;
  onSend: (text: string) => void;
  /** The user talked over lair: stop the turn. */
  onStop: () => void;
  onDecide: (call: string, allow: boolean, always: boolean) => void;
  /** Voice mode turned on or off: turns get the voice style while it is on. */
  onHandsFree: (on: boolean) => void;
};

/** Space belongs to whatever has focus when it types, clicks or toggles; only elsewhere does it talk. */
const takesSpace = (t: EventTarget | null) =>
  t instanceof HTMLElement && t !== document.body && !!t.closest("input, textarea, select, button, a, summary, [contenteditable], [role], [tabindex]");

/** The microphone button (push-to-talk, or hold Space) and voice mode (hands-free, spoken answers, barge-in). */
export function Voice(props: Props) {
  const { api, lang, busy, sink, signal } = props;
  const [status, setStatus] = useState<VoiceStatus | null>(null);
  // The microphone's callback outlives renders: it reads the latest props and status through here.
  const live = useRef({ ...props, status });
  live.current = { ...props, status };
  const [error, setError] = useState<string | null>(null);
  const [offer, setOffer] = useState(false);
  const [handsFree, setHandsFree] = useState(false);
  const hf = useRef(false);
  const [phase, dispatch] = useReducer((p: Phase, e: VoiceEvent) => step(p, e, hf.current), "idle");
  const phaseRef = useRef(phase);
  phaseRef.current = phase;
  const busyRef = useRef(busy);
  busyRef.current = busy;

  const mic = useRef<Mic | null>(null);
  const heard = useRef<Float32Array[]>([]);
  const ep = useRef(new Endpointer());
  const player = useRef(new Player());
  const chunker = useRef(new Chunker());
  const queue = useRef<string[]>([]);
  const working = useRef(false);
  const ended = useRef(false);
  const hush = useRef(new AbortController());
  const pending = useRef<ToolCall | null>(null);
  const asked = useRef(0);

  const refresh = () => api.voice().then(setStatus, () => {});
  useEffect(() => void refresh(), [api]);
  useEffect(
    () => () => {
      mic.current?.close();
      player.current.stop();
    },
    [],
  );

  const ready = async () => {
    const s = await api.voice().catch(() => status);
    setStatus(s);
    if (s?.stt) return true;
    setOffer(true);
    return false;
  };

  const micFailed = (e: unknown) => setError(e instanceof MicError ? T[e.reason] : (e as Error).message);

  async function transcribe(pcm: Float32Array): Promise<string> {
    try {
      const { api, lang, context } = live.current;
      const { last, words } = context();
      return (await api.transcribe(pcmBytes(pcm), { lang, words, last: last.slice(-600) })).text.trim();
    } catch (e) {
      setError((e as Error).message);
      return "";
    }
  }

  const modelVoice = () => {
    const engine = loadPrefs().engine;
    const st = live.current.status;
    return !!st?.tts && (engine === "model" || (engine === "auto" && st.gpu));
  };

  /** Speaks queued sentences one after another; the speech model makes the next while one plays. */
  async function work() {
    if (working.current) return;
    working.current = true;
    const stop = hush.current.signal;
    try {
      while (queue.current.length && !stop.aborted) {
        const text = queue.current.shift()!;
        dispatch({ type: "speak" });
        const { api, lang } = live.current;
        const made = modelVoice() ? await orLocal(api.speech(text, lang, stop), loadPrefs().engine === "auto", stop) : null;
        if (made) {
          for await (const chunk of samples(made.body)) if (!stop.aborted) player.current.play(chunk, made.rate);
        } else if (!(await player.current.sayLocal(text, lang))) {
          setError(T.noVoice);
          queue.current = [];
        }
      }
    } catch (e) {
      if (!stop.aborted) setError((e as Error).message);
    } finally {
      working.current = false;
      if (ended.current && !player.current.playing) dispatch({ type: "done", playing: false });
    }
  }

  const say = (text: string) => {
    const s = speakable(text);
    if (!s || !hf.current) return;
    queue.current.push(s);
    void work();
  };

  /** Stops speaking and drops what was still to say. */
  function silence() {
    hush.current.abort();
    hush.current = new AbortController();
    queue.current = [];
    chunker.current = new Chunker();
    player.current.stop();
  }

  player.current.onIdle = () => {
    if (ended.current && !working.current && !queue.current.length) dispatch({ type: "done", playing: false });
  };

  sink.current = {
    event(e) {
      if (!hf.current) return;
      if (e.event === "answer") chunker.current.push(e.data.text).forEach(say);
      else if (e.event === "tool_call" && e.data.needs_approval) {
        if (loadPrefs().approvals) {
          pending.current = e.data;
          asked.current = 0;
          say(fmt(T.askApproval, { what: [e.data.label, e.data.subject].filter(Boolean).join(" ") || e.data.name }));
          dispatch({ type: "ask" });
        } else say(T.onScreen);
      } else if (e.event === "tool_call") say([e.data.label, e.data.subject].filter(Boolean).join(" "));
      else if (e.event === "tool_result" && pending.current?.id === e.data.id) {
        pending.current = null;
        dispatch({ type: "answered" });
      }
    },
    end() {
      if (!hf.current) return;
      chunker.current.flush().forEach(say);
      chunker.current = new Chunker();
      ended.current = true;
      dispatch({ type: "done", playing: working.current || player.current.playing });
    },
  };

  /** An approval answered by voice, within the rules in `decide.ts`; doubt re-asks once, then defers to the card. */
  function decide(call: ToolCall, text: string) {
    const d = parseDecision(text);
    const a = approval(call.name, d);
    if (a) {
      pending.current = null;
      live.current.onDecide(call.id, a.allow, a.always);
      return true;
    }
    if (++asked.current > 1) {
      say(T.useCard);
      return true;
    }
    say(d === "always" && risky(call.name) ? T.notAlways : T.askAgain);
    return false;
  }

  async function utterance(pcm: Float32Array) {
    dispatch({ type: "heard" });
    const text = await transcribe(pcm);
    const call = pending.current;
    if (call) {
      const done = text ? decide(call, text) : false;
      dispatch({ type: "transcript", sent: done });
      if (!done) dispatch({ type: "ask" });
      return;
    }
    if (text) {
      // A turn the user just talked over may still be closing.
      for (let i = 0; busyRef.current && i < 30; i++) await new Promise((r) => setTimeout(r, 100));
      ended.current = false;
      live.current.onSend(text);
    }
    dispatch({ type: "transcript", sent: !!text });
  }

  /** Each slice of the microphone in voice mode: the orb's levels, interruptions, and finished utterances. */
  function hear(s: Float32Array) {
    const sig = live.current.signal.current;
    sig.listen = Math.min(1, rms(s) * 12);
    sig.pulse = Math.max(sig.pulse, player.current.loudness());
    ep.current.boost = player.current.playing ? 4 : 1;
    const { onset, utterance: done } = ep.current.push(s);
    const p = phaseRef.current;
    if (onset && (p === "speaking" || p === "thinking")) {
      silence();
      live.current.onStop();
      dispatch({ type: "interrupt" });
    }
    if (done && (phaseRef.current === "listening" || phaseRef.current === "asking")) void utterance(done);
  }

  async function toggleHandsFree() {
    setError(null);
    if (hf.current) {
      hf.current = false;
      setHandsFree(false);
      props.onHandsFree(false);
      mic.current?.close();
      mic.current = null;
      silence();
      pending.current = null;
      return dispatch({ type: "close" });
    }
    if (mic.current || !(await ready())) return;
    try {
      ep.current.reset();
      mic.current = await Mic.open(hear);
    } catch (e) {
      return micFailed(e);
    }
    hf.current = true;
    ended.current = !busyRef.current;
    setHandsFree(true);
    props.onHandsFree(true);
    dispatch({ type: "listen" });
  }

  // Space is held: released before the microphone opened, the recording ends as soon as it does.
  const held = useRef(false);

  async function pressStart(byKey = false) {
    if (hf.current || mic.current) return;
    setError(null);
    if (!(await ready())) return;
    heard.current = [];
    try {
      mic.current = await Mic.open((s) => {
        heard.current.push(s);
        live.current.signal.current.listen = Math.min(1, rms(s) * 12);
      });
    } catch (e) {
      return micFailed(e);
    }
    dispatch({ type: "listen" });
    if (byKey && !held.current) void pressEnd();
  }

  async function pressEnd() {
    if (hf.current || !mic.current) return;
    mic.current.close();
    mic.current = null;
    dispatch({ type: "heard" });
    const text = await transcribe(concat(heard.current));
    heard.current = [];
    const send = !!text && loadPrefs().autoSend && !busyRef.current;
    if (text) (send ? live.current.onSend : live.current.onDraft)(text);
    else setError(T.heardNothing);
    dispatch({ type: "transcript", sent: false });
  }

  // Hold Space outside text fields to talk.
  useEffect(() => {
    const down = (e: KeyboardEvent) => {
      if (e.code !== "Space" || e.repeat || takesSpace(e.target) || hf.current) return;
      e.preventDefault();
      held.current = true;
      void pressStart(true);
    };
    const up = (e: KeyboardEvent) => {
      if (e.code !== "Space" || !held.current) return;
      held.current = false;
      void pressEnd();
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
    };
  });

  const talking = phase === "listening" && !handsFree;
  const get = () => {
    const s = status?.suggested;
    if (!s) return;
    const all = [s.stt, ...(status?.tts ? [] : [s.tts])];
    Promise.all(all.map((m) => api.download(m.repo, m.file))).then(
      () => (setOffer(false), setError(T.getting)),
      (e) => setError((e as Error).message),
    );
  };
  const line = handsFree || phase !== "idle" ? T[phase] : null;

  return (
    <span className="voice">
      <button
        type="button"
        className={`attach voice-mic${talking ? " is-on" : ""}`}
        aria-pressed={talking}
        aria-label={talking ? T.micStop : T.mic}
        title={talking ? T.micStop : T.mic}
        disabled={handsFree || phase === "transcribing"}
        onClick={() => void (talking ? pressEnd() : pressStart())}
      >
        <svg viewBox="0 0 24 24" aria-hidden>
          <rect x="9" y="3.5" width="6" height="11" rx="3" />
          <path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v2.5" />
        </svg>
      </button>
      <button
        type="button"
        className={`attach voice-mode${handsFree ? " is-on" : ""}`}
        aria-pressed={handsFree}
        aria-label={handsFree ? T.handsFreeOff : T.handsFree}
        title={handsFree ? T.handsFreeOff : T.handsFree}
        onClick={() => void toggleHandsFree()}
      >
        <svg viewBox="0 0 24 24" aria-hidden>
          <path d="M4 10v4M8 7v10M12 4v16M16 7v10M20 10v4" />
        </svg>
      </button>
      {(line || error || offer) && (
        <span className={`voice-line${error ? " is-error" : ""}`} role="status" aria-live="polite">
          {offer ? T.noModel : (error ?? line)}
          {offer && status?.suggested && (
            <button type="button" className="ghost voice-get" onClick={get}>
              {T.get}
            </button>
          )}
          {(offer || error) && (
            <button type="button" className="ghost voice-x" aria-label={T.dismiss} onClick={() => (setOffer(false), setError(null))}>
              ×
            </button>
          )}
        </span>
      )}
    </span>
  );
}
