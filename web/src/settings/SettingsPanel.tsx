import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import type { Api, AuditEntry, Config, MemoryStatus, SandboxMode, Settings, Status } from "../api";
import { ask } from "../ask";
import { convPath, modelName } from "../api";
import { BrandMark } from "../Brand";
import { isEffort, MODES, num } from "../models";
import { SkillsTab } from "../skills/SkillsPanel";
import { ModelsTab } from "./ModelsTab";
import { LanPairing } from "./LanPairing";
import { CloudModels } from "./CloudModels";
import { VoiceCard } from "../voice/VoiceCard";
import { ago, bytes as size, fmt, LOCALES, messages, setLocale, type Locale } from "../i18n";
import { langOf, loadLang, save as saveKey, type LangPref } from "../storage";

const T = messages("settings");
const K = messages("tasks");

export type Tab = "general" | "models" | "tailnet" | "skills" | "privacy" | "system";
type Props = {
  api: Api;
  open: boolean;
  onClose: () => void;
  /** The tab shown when the panel opens; the last one used otherwise. */
  tab?: Tab;
  /** A model finished downloading. */
  onModelsChanged: () => void;
};

const TABS = (["general", "models", "tailnet", "skills", "privacy", "system"] as Tab[]).map((id) => ({ id, label: T.tabs[id] }));

/** Saves `change` on top of everything else the UI saved, then says `what` was saved; false when it was refused. */
export type Save = (change: Config, what: string) => Promise<boolean>;

export function SettingsPanel({ api, open, onClose, tab: openOn, onModelsChanged }: Props) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [tab, setTab] = useState<Tab>("general");
  const [st, setSt] = useState<Settings | null>(null);
  const [notice, setNotice] = useState<{ ok: boolean; text: string } | null>(null);

  const refresh = useCallback(() => {
    api.settings().then(setSt, (e) => setNotice({ ok: false, text: (e as Error).message }));
  }, [api]);

  useEffect(() => {
    const d = dialog.current;
    if (!d) return;
    if (open && !d.open) {
      d.showModal();
      if (openOn) setTab(openOn);
      setNotice(null);
      refresh();
    } else if (!open && d.open) d.close();
  }, [open, refresh, openOn]);

  const save: Save = async (change, what) => {
    try {
      await api.saveSettings(change);
      setNotice({ ok: true, text: what });
      refresh();
      return true;
    } catch (e) {
      setNotice({ ok: false, text: (e as Error).message });
      return false;
    }
  };

  return (
    <dialog ref={dialog} className="panel" onClose={onClose} aria-labelledby="settings-title">
      <header className="panel-head">
        <h2 id="settings-title">
          <BrandMark size={22} />
          {T.settings}
        </h2>
        <button className="ghost" onClick={onClose}>
          {T.close}
        </button>
      </header>
      <p className="panel-intro">
        {T.intro}
      </p>

      <div className="tabs" role="tablist">
        {TABS.map((t) => (
          <button key={t.id} role="tab" aria-selected={tab === t.id} onClick={() => setTab(t.id)}>
            {t.label}
          </button>
        ))}
      </div>

      {notice && (
        <p className={notice.ok ? "notice-ok" : "error"} role="status">
          {notice.text}
        </p>
      )}

      {st && tab === "general" && <General st={st} save={save} />}
      {st && tab === "general" && <MemoryCard api={api} st={st} save={save} say={(text, ok = true) => setNotice({ ok, text })} />}
      {tab === "general" && <VoiceCard api={api} say={(text, ok = true) => setNotice({ ok, text })} />}
      {st && tab === "models" && <CloudModels st={st} save={save} />}
      {tab === "models" && (
        <ModelsTab
          api={api}
          nodes={st?.discovered.map((n) => n.name) ?? []}
          onInstalled={() => {
            refresh();
            onModelsChanged();
          }}
        />
      )}
      {st && tab === "tailnet" && <Tailnet st={st} save={save} />}
      {tab === "tailnet" && (
        <LanPairing
          api={api}
          say={(text, ok = true) => setNotice({ ok, text })}
          onPaired={() => {
            refresh();
            onModelsChanged();
          }}
        />
      )}
      {tab === "skills" && (
        <>
          {st && <SkillsIndex st={st} save={save} />}
          <SkillsTab api={api} />
        </>
      )}
      {st && tab === "privacy" && <Privacy api={api} st={st} save={save} />}
      {st && tab === "system" && <System st={st} />}
    </dialog>
  );
}

/** A setting given on the command line: shown, but not editable here. */
const locked = (st: Settings, key: keyof Config) => st.flags[key] !== undefined && st.flags[key] !== null;

/** One labelled setting with its hint, and the reason when the command line holds it. */
function Field({ id, label, hint, flag, children }: { id: string; label: string; hint: string; flag: boolean; children: ReactNode }) {
  return (
    <>
      <label htmlFor={id}>{label}</label>
      {children}
      {flag && <p className="flag-note">{T.flagNote}</p>}
      <p className="hint">{hint}</p>
    </>
  );
}

/** The value a text setting shows: the flag's when there is one, else what was saved. */
const shown = (st: Settings, key: "searxng" | "skillsIndex" | "name" | "verify") => st.flags[key] ?? st.saved[key] ?? "";
/** A field's text; `undefined` for a disabled field, which the form leaves out, so a flag's setting is never cleared. */
const text = (form: HTMLFormElement, name: string) => {
  const v = new FormData(form).get(name);
  return v === null ? undefined : String(v);
};

function SkillsIndex({ st, save }: { st: Settings; save: Save }) {
  return (
    <form
      className="set-grid"
      onSubmit={(e) => {
        e.preventDefault();
        save({ skillsIndex: text(e.currentTarget, "skillsIndex") }, T.indexSaved);
      }}
    >
      <Field id="set-skills-index" label={T.index} hint={T.indexHint} flag={locked(st, "skillsIndex")}>
        <input id="set-skills-index" name="skillsIndex" type="url" defaultValue={shown(st, "skillsIndex")} disabled={locked(st, "skillsIndex")} placeholder="https://…/skills.json" />
      </Field>
      <div className="editor-actions">
        <button className="solid">{T.save}</button>
      </div>
    </form>
  );
}

const isSandboxMode = (v: string): v is SandboxMode => v === "auto" || v === "strict" || v === "off";

/** Applies at once and stays in this browser, like the theme; not a server setting. */
function LanguagePick() {
  const [pref, setPref] = useState<LangPref>(loadLang);
  return (
    <Field id="set-lang" label={T.language} hint={T.languageHint} flag={false}>
      <select
        id="set-lang"
        value={pref}
        onChange={(e) => {
          const next = e.target.value as LangPref;
          setPref(next);
          saveKey("lang", next === "system" ? "" : next);
          setLocale(langOf(next));
        }}
      >
        <option value="system">{T.languageSystem}</option>
        {(Object.entries(LOCALES) as [Locale, string][]).map(([code, name]) => (
          <option key={code} value={code} lang={code}>
            {name}
          </option>
        ))}
      </select>
    </Field>
  );
}

function General({ st, save }: { st: Settings; save: Save }) {
  const sb = st.system.sandbox;
  return (
    <form
      className="set-grid"
      onSubmit={async (e) => {
        e.preventDefault();
        const form = e.currentTarget;
        const reasoning = text(form, "reasoning");
        const sandbox = text(form, "sandbox");
        const verify = text(form, "verify");
        // An empty token field means "leave it as it is": the saved one is never shown to be edited.
        const hfToken = text(form, "hfToken") || undefined;
        const saved = await save(
          {
            searxng: text(form, "searxng"),
            reasoning: reasoning && isEffort(reasoning) ? reasoning : undefined,
            // Only this machine may change these two: named unchanged, they would refuse the whole form elsewhere.
            sandbox: sandbox && isSandboxMode(sandbox) && sandbox !== sb.mode ? sandbox : undefined,
            verify: verify === shown(st, "verify") ? undefined : verify,
            hfToken,
          },
          T.generalSaved,
        );
        if (saved) form.querySelector<HTMLInputElement>("#set-hf-token")!.value = "";
      }}
    >
      <LanguagePick />
      <Field id="set-searxng" label={T.searxng} hint={T.searxngHint} flag={locked(st, "searxng")}>
        <input id="set-searxng" name="searxng" type="url" defaultValue={shown(st, "searxng")} disabled={locked(st, "searxng")} placeholder="http://localhost:8888" />
      </Field>
      <Field id="set-reasoning" label={T.reasoning} hint={T.reasoningHint} flag={locked(st, "reasoning")}>
        <select id="set-reasoning" name="reasoning" defaultValue={st.system.reasoning} disabled={locked(st, "reasoning")}>
          {MODES.map((m) => (
            <option key={m.value} value={m.value}>
              {m.label}: {m.hint}
            </option>
          ))}
        </select>
      </Field>
      <Field id="set-sandbox" label={T.sandbox} hint={T.sandboxHint} flag={locked(st, "sandbox")}>
        <select id="set-sandbox" name="sandbox" key={sb.mode} defaultValue={sb.mode} disabled={locked(st, "sandbox")}>
          {(["auto", "strict", "off"] as const).map((value) => ({ value, ...T.sandboxModes[value] })).map((m) => (
            <option key={m.value} value={m.value}>
              {m.label}: {m.hint}
            </option>
          ))}
        </select>
      </Field>
      <p className="sandbox-status" aria-live="polite">
        <span className={`badge${sb.active ? " is-live" : sb.mode === "strict" ? " is-warn" : ""}`}>
          {sb.active ? fmt(T.sandboxActive, { backend: sb.backend ?? "sandbox" }) : T.sandboxInactive}
        </span>
        <span>{sb.detail}</span>
      </p>
      <Field id="set-verify" label={T.verify} hint={T.verifyHint} flag={locked(st, "verify")}>
        <input id="set-verify" name="verify" className="mono" defaultValue={shown(st, "verify")} disabled={locked(st, "verify")} placeholder="cargo check" />
      </Field>
      <Field id="set-hf-token" label={T.hfToken} hint={T.hfTokenHint} flag={locked(st, "hfToken")}>
        <input
          id="set-hf-token"
          name="hfToken"
          type="password"
          autoComplete="off"
          disabled={locked(st, "hfToken")}
          placeholder={st.saved.hfToken || st.flags.hfToken ? T.hfTokenSet : "hf_…"}
        />
      </Field>
      <div className="editor-actions">
        {st.saved.hfToken && !locked(st, "hfToken") && (
          <button type="button" className="ghost" onClick={() => save({ hfToken: "" }, T.hfTokenCleared)}>
            {T.hfTokenClear}
          </button>
        )}
        <button className="solid">{T.save}</button>
      </div>
    </form>
  );
}

/** Memory: on or off, what it holds, and the embedding model that lets it search by meaning. */
function MemoryCard({ api, st, save, say }: { api: Api; st: Settings; save: Save; say: (text: string, ok?: boolean) => void }) {
  const [m, setM] = useState<MemoryStatus | null>(null);
  const [getting, setGetting] = useState(false);
  const refresh = useCallback(() => {
    api.memory().then(setM, () => {});
  }, [api]);
  useEffect(refresh, [refresh, st]);
  if (!m) return null;
  const run = (what: () => Promise<unknown>, done: string) => what().then(() => (say(done), refresh()), (e) => say((e as Error).message, false));
  return (
    <section className="memory-card" aria-label={T.memory}>
      <h3 className="models-head">{T.memory}</h3>
      <label className="set-toggle">
        <input
          type="checkbox"
          checked={m.enabled}
          disabled={locked(st, "memory")}
          onChange={(e) => save({ memory: e.currentTarget.checked }, T.memorySaved)}
        />
        <span>
          {T.memoryOn}
          <span className="hint">{T.memoryHint}</span>
        </span>
      </label>
      {m.enabled && (
        <>
          <p className="hint">
            {fmt(T.memoryCount, { n: m.pieces, e: m.embedded })}. {m.model ? fmt(T.memoryModel, { model: m.model }) : T.memoryNoModel}
          </p>
          <div className="editor-actions">
            {!m.model && (
              <button
                type="button"
                className="solid"
                disabled={getting}
                onClick={() => (setGetting(true), run(() => api.download(m.suggested.repo, m.suggested.file), T.memoryGetting))}
              >
                {T.memoryGet}
              </button>
            )}
            {m.pieces > 0 && (
              <button type="button" className="ghost" onClick={async () => (await ask(T.memoryConfirm, T.memoryClear)) && run(api.clearMemory, T.memoryCleared)}>
                {T.memoryClear}
              </button>
            )}
          </div>
        </>
      )}
    </section>
  );
}

/** Is tailscaled here, is it up, and how other machines reach this lair. */
function TailStatusCard({ st }: { st: Settings }) {
  const [copied, setCopied] = useState(false);
  const s = st.tailscale.status;
  const localOnly = /^(127\.|localhost|\[::1\])/.test(st.system.addr);
  const tone = s?.running ? "is-ok" : s ? "is-warn" : "is-off";
  const title = s?.running ? T.connected : s ? `Tailscale ${s.state === "NeedsLogin" ? T.needsLogin : T.stopped}` : T.noTailscale;
  return (
    <section className={`tail-card ${tone}`} aria-live="polite">
      <header>
        <span className="tail-dot" aria-hidden />
        <strong>{title}</strong>
        {s?.host && <span className="badge">{s.host}</span>}
      </header>
      {s?.running && (
        <>
          {s.ips.length > 0 && <p className="mono tail-ips">{s.ips.join(" · ")}</p>}
          {s.url && (
            <div className="tail-url">
              <code>{s.url}</code>
              <button
                type="button"
                className="ghost"
                onClick={() => navigator.clipboard?.writeText(s.url!).then(() => (setCopied(true), setTimeout(() => setCopied(false), 1500)))}
              >
                {copied ? T.copied : T.copy}
              </button>
            </div>
          )}
          {localOnly ? (
            <p className="hint tail-warn">
              {T.localOnly1}
              <code>{st.system.addr}</code>
              {T.localOnly2}
              <code>lair serve --host 0.0.0.0</code>
              {T.localOnly3}
            </p>
          ) : (
            <p className="hint">{T.openAnywhere}</p>
          )}
        </>
      )}
      {s && !s.running && (
        <p className="hint">
          {T.run1}
          <code>sudo tailscale up</code>
          {T.run2}
        </p>
      )}
      {!s && (
        <p className="hint">
          {st.tailscale.socket ? T.noSocket : T.install1}
          {!st.tailscale.socket && <code>sudo tailscale up</code>}
          {!st.tailscale.socket && T.install2}
        </p>
      )}
    </section>
  );
}

function Tailnet({ st, save }: { st: Settings; save: Save }) {
  const flagPeers = st.flags.peers ?? [];
  return (
    <>
      <TailStatusCard st={st} />
      <label className="set-toggle">
        <input
          type="checkbox"
          checked={st.system.trustTailnet}
          onChange={(e) => save({ trustTailnet: e.currentTarget.checked }, T.tailSaved)}
        />
        <span>
          <strong>{T.trust}</strong>
          <span className="hint">
            {st.system.token
              ? T.trustOn
              : T.trustOff}
          </span>
        </span>
      </label>
      <label className="set-toggle">
        <input
          type="checkbox"
          checked={st.system.acceptRemoteTasks}
          disabled={locked(st, "acceptRemoteTasks")}
          onChange={(e) => save({ acceptRemoteTasks: e.currentTarget.checked }, K.acceptSaved)}
        />
        <span>
          <strong>{K.acceptRemote}</strong>
          <span className="hint">{K.acceptRemoteHint}</span>
        </span>
      </label>
      <form
        className="set-grid"
        onSubmit={(e) => {
          e.preventDefault();
          const peers = (text(e.currentTarget, "peers") ?? "").split("\n").map((l) => l.trim()).filter(Boolean);
          save({ name: text(e.currentTarget, "name"), peers }, T.tailSaved);
        }}
      >
        <Field id="set-name" label={T.nodeName} hint={T.nodeNameHint} flag={locked(st, "name")}>
          <input id="set-name" name="name" defaultValue={shown(st, "name")} disabled={locked(st, "name")} placeholder={st.system.autoName} maxLength={64} />
        </Field>
        <Field id="set-peers" label={T.peers} hint={T.peersHint} flag={false}>
          <textarea id="set-peers" name="peers" rows={3} defaultValue={(st.saved.peers ?? []).join("\n")} placeholder="10.1.2.3:8080" />
        </Field>
        {flagPeers.length > 0 && <p className="flag-note">
            {T.flagPeers}
            {flagPeers.join(", ")}.
          </p>}
        <div className="editor-actions">
          <button className="solid">{T.save}</button>
        </div>
      </form>

      <div className="discovered">
        <h3>{T.discovered}</h3>
        {st.discovered.length === 0 && <p className="hint">{T.noneDiscovered}</p>}
        <ul className="skill-list">
          {st.discovered.map((n) => (
            <li key={n.name}>
              <div className="skill-main">
                <span className="skill-name">{n.name}</span>
                <span className="badge">v{n.version}</span>
                <span className="skill-desc">
                  {n.models.length === 0 ? T.noModels : fmt(T.nModels, { n: n.models.length, list: n.models.map(modelName).join(", ") })}
                </span>
              </div>
            </li>
          ))}
        </ul>
      </div>
    </>
  );
}

/** Bytes as `12 kB`, `3.4 MB`, `1.2 GB`. */
const bytes = (n: number) => (n < 1e6 ? size(n, "kilobyte") : n < 1e9 ? size(n, "megabyte") : size(n, "gigabyte"));

/** `/privacy` and `lair audit`: what left this machine, the command sandbox, and what the agent ran. */
function Privacy({ api, st, save }: { api: Api; st: Settings; save: Save }) {
  const [status, setStatus] = useState<Status | null>(null);
  const [log, setLog] = useState<{ path: string | null; entries: AuditEntry[] } | null>(null);
  useEffect(() => {
    api.status().then(setStatus, () => {});
    api.audit(100).then(setLog, () => {});
  }, [api]);
  const used = status?.egress.tally.filter((t) => t.requests > 0) ?? [];
  const sb = st.system.sandbox;
  const now = Math.floor(Date.now() / 1000);
  return (
    <div className="set-grid">
      <label className="set-toggle">
        <input
          type="checkbox"
          checked={st.flags.offline ?? st.saved.offline ?? false}
          disabled={locked(st, "offline")}
          onChange={(e) => save({ offline: e.currentTarget.checked }, e.currentTarget.checked ? T.offlineOn : T.offlineOff)}
        />
        <span>
          {T.offline}
          <span className="hint">
            {T.offlineHint} {T.offlineGaps}
          </span>
        </span>
      </label>
      <h3>{T.egress}</h3>
      {status && (
        <p className="sandbox-status">
          <span className={`badge${status.egress.left ? " is-warn" : " is-live"}`}>{status.egress.badge}</span>
          <span>{T.egressHint}</span>
        </p>
      )}
      {status && used.length === 0 && <p className="hint">{T.nothingLeft}</p>}
      {used.length > 0 && (
        <ul className="skill-list">
          {used.map((t) => (
            <li key={t.name}>
              <div className="skill-main">
                <span className="skill-name">{(T.dest as Record<string, string | undefined>)[t.name] ?? t.name}</span>
                <span className="badge">{fmt(T.requests, { n: t.requests })}</span>
                <span className="badge">{fmt(T.received, { size: bytes(t.bytes) })}</span>
              </div>
            </li>
          ))}
          {status?.egress.hosts?.map((h) => (
            <li key={h.host}>
              <div className="skill-main">
                <span className="skill-name">☁ {h.host}</span>
                <span className="badge">{fmt(T.requests, { n: h.requests })}</span>
                <span className="badge is-warn">{fmt(T.sent, { size: bytes(h.sent) })}</span>
                <span className="badge">{fmt(T.received, { size: bytes(h.received) })}</span>
              </div>
            </li>
          ))}
        </ul>
      )}
      <h3>{T.sandbox}</h3>
      <p className="sandbox-status">
        <span className={`badge${sb.active ? " is-live" : sb.mode === "strict" ? " is-warn" : ""}`}>
          {sb.active ? fmt(T.sandboxActive, { backend: sb.backend ?? "sandbox" }) : T.sandboxInactive}
        </span>
        <span>{sb.detail}</span>
      </p>
      <h3>{T.audit}</h3>
      {log && (
        <p className="hint">
          {log.path ? (
            <>
              {T.auditHint}
              <code>{log.path}</code>
            </>
          ) : (
            T.auditOff
          )}
        </p>
      )}
      {log?.path && log.entries.length === 0 && <p className="hint">{T.auditEmpty}</p>}
      {log && log.entries.length > 0 && (
        <ol className="audit-list">
          {log.entries.map((e, i) => (
            <li key={i}>
              <span className="mono hint">{ago(Math.max(0, now - e.at))}</span>
              <strong>{e.tool}</strong>
              <span className={`badge${e.status === "ok" ? " is-live" : " is-warn"}`}>{e.status}</span>
              {e.subject && <code title={e.subject}>{e.subject}</code>}
              {e.sandbox && <span className="badge">sandbox {e.sandbox}</span>}
              <a className="hint" href={convPath(e.conv)}>
                {T.chat} {e.conv.slice(0, 8)}
              </a>
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

function System({ st }: { st: Settings }) {
  return (
    <div className="set-grid">
      <h3>{T.server}</h3>
      <dl className="system-facts">
        <div>
          <dt>{T.version}</dt>
          <dd>{st.system.version}</dd>
        </div>
        <div>
          <dt>{T.token}</dt>
          <dd>{st.system.token ? T.on : T.off}</dd>
        </div>
        <div>
          <dt>{T.workspace}</dt>
          <dd className="mono">{st.system.workspace}</dd>
        </div>
        <div>
          <dt>{T.sandbox}</dt>
          <dd>
            {st.system.sandbox.active
              ? `${st.system.sandbox.backend} (${st.system.sandbox.mode})`
              : `${T.sandboxInactive.toLowerCase()} (${st.system.sandbox.mode})`}
          </dd>
        </div>
      </dl>
      <h3>{T.models}</h3>
      <ul className="skill-list">
        {st.system.models.map((m) => (
          <li key={m.id}>
            <div className="skill-main">
              <span className="skill-name">{m.id}</span>
              {m.thinks && <span className="badge">{T.thinks}</span>}
              {m.vision && <span className="badge">{T.vision}</span>}
              {m.loaded && <span className="badge is-live">{T.loaded}</span>}
            </div>
          </li>
        ))}
      </ul>
      {st.system.models.length === 0 && <p className="hint">{T.noGguf}</p>}
      {!st.system.models.some((m) => m.vision) && (
        <p className="hint">
          {T.visionHint1}
          <code>mmproj-*.gguf</code>
          {T.visionHint2}
        </p>
      )}
      <p className="hint">
        {T.flags1}
        <code>lair serve --help</code>
        {T.flags2}
      </p>
    </div>
  );
}
