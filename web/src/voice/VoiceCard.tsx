import { useEffect, useState } from "react";
import type { Api, VoiceStatus } from "../api";
import { fmt, messages } from "../i18n";
import { save } from "../storage";
import { loadPrefs, type VoicePrefs } from "./Voice";

const T = messages("voice");

/** Settings → Voice: the speech models here, how answers are spoken, and the per-browser voice choices. */
export function VoiceCard({ api, say }: { api: Api; say: (text: string, ok?: boolean) => void }) {
  const [st, setSt] = useState<VoiceStatus | null>(null);
  const [prefs, setPrefs] = useState(loadPrefs);
  const [getting, setGetting] = useState(false);
  useEffect(() => void api.voice().then(setSt, () => {}), [api]);
  if (!st) return null;
  const set = (change: Partial<VoicePrefs>) => {
    const next = { ...prefs, ...change };
    setPrefs(next);
    save("voice", JSON.stringify(next));
    say(T.saved);
  };
  const missing = [...(st.stt ? [] : [st.suggested.stt]), ...(st.tts ? [] : [st.suggested.tts])];
  const get = () => {
    setGetting(true);
    Promise.all(missing.map((m) => api.download(m.repo, m.file))).then(
      () => say(T.getting),
      (e) => (setGetting(false), say((e as Error).message, false)),
    );
  };
  return (
    <section className="memory-card" aria-label={T.title}>
      <h3 className="models-head">{T.title}</h3>
      <p className="hint">{T.hint}</p>
      <p className="hint">
        {st.stt ? fmt(T.stt, { model: st.stt }) : T.sttNone} {st.tts ? fmt(T.tts, { model: st.tts }) : T.ttsNone}
      </p>
      {missing.length > 0 && (
        <div className="editor-actions">
          <button type="button" className="solid" disabled={getting} onClick={get}>
            {T.getModels}
          </button>
        </div>
      )}
      <label htmlFor="voice-engine">{T.engine}</label>
      <select id="voice-engine" value={prefs.engine} onChange={(e) => set({ engine: e.currentTarget.value as VoicePrefs["engine"] })}>
          <option value="auto">{T.engineAuto}</option>
          <option value="model">{T.engineModel}</option>
          <option value="system">{T.engineSystem}</option>
      </select>
      <label className="set-toggle">
        <input type="checkbox" checked={prefs.autoSend} onChange={(e) => set({ autoSend: e.currentTarget.checked })} />
        <span>
          {T.autoSend}
          <span className="hint">{T.autoSendHint}</span>
        </span>
      </label>
      <label className="set-toggle">
        <input type="checkbox" checked={prefs.approvals} onChange={(e) => set({ approvals: e.currentTarget.checked })} />
        <span>
          {T.approvals}
          <span className="hint">{T.approvalsHint}</span>
        </span>
      </label>
    </section>
  );
}
