import { useState } from "react";
import type { Provider, ProviderKind, Settings } from "../api";
import { fmt, messages } from "../i18n";
import type { Save } from "./SettingsPanel";

const T = messages("cloud");

const KINDS: ProviderKind[] = ["anthropic", "openai", "gemini"];
/** Where a provider's key comes from when none is saved, as the server reads it; a base URL of its own gets none. */
const ENV: Record<ProviderKind, string> = { anthropic: "ANTHROPIC_API_KEY", openai: "OPENAI_API_KEY", gemini: "GEMINI_API_KEY" };

type Props = { st: Settings; save: Save };

/** Cloud providers with the user's own key, and hybrid routing. Off until a provider is added. */
export function CloudModels({ st, save }: Props) {
  const providers = st.saved.providers ?? [];
  const cloud = st.system.cloud ?? [];
  const [kind, setKind] = useState<ProviderKind>("anthropic");
  const router = st.flags.router ?? st.saved.router ?? "off";
  const frontier = st.flags.frontier ?? st.saved.frontier ?? cloud[0]?.id ?? "";

  return (
    <section className="memory-card" aria-label={T.title}>
      <h3 className="models-head">{T.title}</h3>
      <p className="hint">{T.intro}</p>
      {providers.length === 0 && <p className="hint">{T.none}</p>}
      <ul className="skill-list">
        {providers.map((p) => (
          <li key={p.name}>
            <div className="skill-main">
              <span className="skill-name">☁ {p.name}</span>
              <span className="skill-desc">{cloud.filter((m) => m.node === p.name).map((m) => m.id).join(", ")}</span>
              <span className="tag">{p.kind}</span>
              {p.base && <span className="tag">{p.base}</span>}
              {(p.key || !p.base) && <span className={`tag${p.key ? " is-on" : ""}`}>{p.key ? T.keySet : fmt(T.keyEnv, { env: ENV[p.kind] })}</span>}
            </div>
            <div className="skill-actions">
              <button className="ghost" onClick={() => save({ providers: providers.filter((o) => o.name !== p.name) }, T.removed)}>
                {T.remove}
              </button>
            </div>
          </li>
        ))}
      </ul>

      <form
        className="set-grid"
        onSubmit={(e) => {
          e.preventDefault();
          const f = new FormData(e.currentTarget);
          const value = (k: string) => String(f.get(k) ?? "").trim();
          const added: Provider = {
            kind,
            name: value("name") || undefined,
            base: value("base") || undefined,
            key: value("key") || undefined,
            models: value("models").split(",").map((m) => m.trim()).filter(Boolean),
          };
          const form = e.currentTarget;
          // Saved providers go back as they came (a saved key as `true`), so the server keeps their keys.
          save({ providers: [...providers, added] }, T.added).then((ok) => ok && form.reset());
        }}
      >
        <label htmlFor="cloud-kind">{T.kind}</label>
        <select id="cloud-kind" value={kind} onChange={(e) => setKind(e.target.value as ProviderKind)}>
          {KINDS.map((k) => (
            <option key={k} value={k}>
              {T.kinds[k]}
            </option>
          ))}
        </select>
        <label htmlFor="cloud-name">{T.name}</label>
        <input id="cloud-name" name="name" placeholder={kind} autoComplete="off" />
        <p className="hint">{T.nameHint}</p>
        <label htmlFor="cloud-base">{T.base}</label>
        <input id="cloud-base" name="base" type="url" placeholder="https://openrouter.ai/api/v1" />
        <p className="hint">{T.baseHint}</p>
        <label htmlFor="cloud-key">{T.key}</label>
        <input id="cloud-key" name="key" type="password" autoComplete="off" />
        <p className="hint">{fmt(T.keyHint, { env: ENV[kind] })}</p>
        <label htmlFor="cloud-models">{T.models}</label>
        <input id="cloud-models" name="models" className="mono" required={kind !== "anthropic"} placeholder={kind === "anthropic" ? "claude-opus-5-5, claude-sonnet-5-5" : ""} />
        <p className="hint">{T.modelsHint}</p>
        <div className="editor-actions">
          <button className="solid">{T.add}</button>
        </div>
      </form>

      {cloud.length > 0 && (
        <form
          className="set-grid"
          onSubmit={(e) => {
            e.preventDefault();
            const f = new FormData(e.currentTarget);
            save({ router: f.get("router") === "hybrid" ? "hybrid" : "off", frontier: String(f.get("frontier") ?? "") }, T.routerSaved);
          }}
        >
          <label htmlFor="cloud-router">{T.router}</label>
          <select id="cloud-router" name="router" defaultValue={router} key={router}>
            <option value="off">{T.routerOff}</option>
            <option value="hybrid">{T.routerHybrid}</option>
          </select>
          <p className="hint">{T.routerHint}</p>
          <label htmlFor="cloud-frontier">{T.frontier}</label>
          <select id="cloud-frontier" name="frontier" defaultValue={frontier} key={frontier}>
            {cloud.map((m) => (
              <option key={m.id} value={m.id}>
                {m.id}
              </option>
            ))}
          </select>
          <div className="editor-actions">
            <button className="solid">{T.save}</button>
          </div>
        </form>
      )}
    </section>
  );
}
