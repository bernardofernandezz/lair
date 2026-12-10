import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { Api, Download, Fit, Hardware, HubFile, HubRepo, LoadedModel, ModelInfo, Suggestion, Why } from "../api";
import { ask } from "../ask";
import { ModelTags } from "../ModelTags";
import { bareName, gb, num } from "../models";
import { fmt, messages } from "../i18n";

const T = messages("modelsTab");

const FIT: Record<Fit, { label: string; hint: string }> = T.fit;

const active = (d: Download) => !d.finished && !d.error;
const keyOf = (d: { repo: string; file: string }) => `${d.repo}/${d.file}`;

/** A suggestion's reasons as one line: "trusted publisher · runs fully on this machine · fast here". */
const reasonLine = (why: Why[]) => why.map((w) => T.why[w]).filter(Boolean).join(" · ");

/** Find models on Hugging Face, see which fit this machine, and download them. */
export function ModelsTab({ api: here, nodes, onInstalled }: { api: Api; nodes: string[]; onInstalled: () => void }) {
  // `""` is this machine; another node judges its own hardware and downloads to its own disk.
  const [node, setNode] = useState("");
  const api = useMemo(() => (node ? { ...here, ...here.at(node) } : here), [here, node]);
  const [hw, setHw] = useState<Hardware | null>(null);
  const [suggested, setSuggested] = useState<Suggestion[] | null>(null);
  const [downloads, setDownloads] = useState<Download[]>([]);
  const [query, setQuery] = useState("");
  const [repos, setRepos] = useState<HubRepo[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  // Bumped when a download finishes, so file lists show what is now installed.
  const [installed, setInstalled] = useState(0);
  const finished = useRef(new Set<string>());
  const [local, setLocal] = useState<{ models: ModelInfo[]; loaded: LoadedModel[] } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const fail = (e: unknown) => setError((e as Error).message);

  useEffect(() => {
    api.downloads().then(setDownloads, fail);
  }, [api]);
  // Again after each download: what is installed changed, and so did the free memory.
  useEffect(() => {
    api.suggested().then(setSuggested, (e) => (setSuggested([]), fail(e)));
    api.localModels().then(setLocal, fail);
    api.hardware().then(setHw, fail);
  }, [api, installed]);

  const polling = downloads.some(active);
  useEffect(() => {
    if (!polling) return;
    const t = setInterval(() => api.downloads().then(setDownloads, () => {}), 1000);
    return () => clearInterval(t);
  }, [api, polling]);
  useEffect(() => {
    const done = downloads.filter((d) => d.finished && !finished.current.has(keyOf(d)));
    if (!done.length) return;
    done.forEach((d) => finished.current.add(keyOf(d)));
    setInstalled((n) => n + 1);
    onInstalled();
  }, [downloads, onInstalled]);

  useEffect(() => {
    const q = query.trim();
    if (!q) return setRepos(null);
    const t = setTimeout(() => api.searchHub(q).then(setRepos, fail), 400);
    return () => clearTimeout(t);
  }, [api, query]);

  const start = useCallback(
    async (repo: string, file: string) => {
      setError(null);
      try {
        await api.download(repo, file);
        setDownloads(await api.downloads());
      } catch (e) {
        fail(e);
      }
    },
    [api],
  );

  const cancel = async (d: Download) => {
    try {
      await api.cancelDownload(d.repo, d.file);
      setDownloads(await api.downloads());
    } catch (e) {
      fail(e);
    }
  };

  /** Runs a change to the installed models, then shows them (and the memory they use) again. */
  const change = async (what: () => Promise<string | void>) => {
    setError(null);
    setNotice(null);
    try {
      setNotice((await what()) ?? null);
      setInstalled((n) => n + 1);
      onInstalled();
    } catch (e) {
      fail(e);
    }
  };
  const remove = async (m: ModelInfo) => {
    if (!(await ask(fmt(T.confirmRemove, { model: m.id }), T.remove))) return;
    change(async () => fmt(T.freed, { size: gb((await api.removeModel(m.id)).freed) }));
  };

  const running = (repo: string, file: string) => downloads.find((d) => d.repo === repo && d.file === file && active(d));

  return (
    <div className="models-tab">
      {nodes.length > 0 && (
        <label className="node-pick">
          {T.machine}{" "}
          <select
            value={node}
            onChange={(e) => {
              setHw(null);
              setSuggested(null);
              setLocal(null);
              setNode(e.target.value);
            }}
          >
            <option value="">{T.thisMachine}</option>
            {nodes.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </select>
        </label>
      )}
      <HardwarePanel hw={hw} />

      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}

      {notice && (
        <p className="hint" role="status">
          {notice}
        </p>
      )}

      <section aria-label={T.onDisk}>
        <h3 className="models-head">{T.onDisk}</h3>
        {local?.models.length === 0 && <p className="hint">{T.none}</p>}
        <ul className="skill-list">
          {local?.models.map((m) => {
            const loaded = local.loaded.find((l) => l.id === m.id);
            return (
              <li key={m.id}>
                <div className="skill-main">
                  <span className="skill-name">
                    {bareName(m.id)}
                    {loaded && <span className="badge is-live">{T.inMemory}</span>}
                  </span>
                  {loaded && <span className="skill-desc">{fmt(T.loadedAs, { gpu: loaded.gpu_layers, layers: loaded.layers, ctx: loaded.ctx })}</span>}
                  {/* In memory shows as the badge by its name. */}
                  <ModelTags {...m} name={m.id} loaded={false} />
                </div>
                <div className="skill-actions">
                  {loaded && (
                    <button className="ghost" title={T.unloadHint} disabled={loaded.busy} onClick={() => change(() => api.unloadModel(m.id))}>
                      {T.unload}
                    </button>
                  )}
                  <button className="ghost" disabled={loaded?.busy} onClick={() => remove(m)}>
                    {T.remove}
                  </button>
                </div>
              </li>
            );
          })}
        </ul>
      </section>

      {downloads.length > 0 && (
        <section aria-label={T.downloads}>
          <h3 className="models-head">{T.downloads}</h3>
          <ul className="skill-list">
            {downloads.map((d) => (
              <li key={keyOf(d)} className="download">
                <div className="skill-main">
                  <span className="skill-name">{d.file}</span>
                  <span className="skill-desc">
                    {d.error ? d.error : d.finished ? T.ready : d.verifying ? T.verifying : fmt(T.of, { done: gb(d.done), total: gb(d.total) })}
                  </span>
                  {active(d) && (
                    <progress max={d.total || 1} value={d.done} aria-label={fmt(T.downloading, { file: d.file })} />
                  )}
                </div>
                <div className="skill-actions">
                  {d.error && (
                    <button className="solid" title={T.resumeHint} onClick={() => start(d.repo, d.file)}>
                      {T.resume}
                    </button>
                  )}
                  <button className="ghost" onClick={() => cancel(d)}>
                    {active(d) ? T.cancel : T.dismiss}
                  </button>
                </div>
              </li>
            ))}
          </ul>
        </section>
      )}

      <section aria-label={T.recommended}>
        <h3 className="models-head">{T.forThis}</h3>
        <p className="hint">{T.forThisHint}</p>
        {!suggested && <p className="hint">{T.asking}</p>}
        {suggested?.length === 0 && <p className="hint">{T.hfDown}</p>}
        <ul className="skill-list">
          {suggested?.map((s) => (
            <li key={s.repo} className={s.best ? "is-best" : undefined}>
              <div className="skill-main">
                <span className="skill-name">
                  {s.repo.split("/").pop()!.replace(/-GGUF$/i, "")}
                  {s.best && <span className="badge is-live">{T.best}</span>}
                </span>
                <span className="skill-desc">{[reasonLine(s.why), s.about].filter(Boolean).join(". ")}</span>
                {s.pick && <FileTags file={s.pick} vision={s.vision} thinks={s.thinks} />}
              </div>
              <div className="skill-actions">
                {s.pick ? (
                  <DownloadButton file={s.pick} running={running(s.repo, s.pick.name)} onStart={() => start(s.repo, s.pick!.name)} />
                ) : (
                  <span className="hint">{T.noFit}</span>
                )}
              </div>
            </li>
          ))}
        </ul>
      </section>

      <section aria-label={T.search}>
        <h3 className="models-head">{T.search}</h3>
        <div className="field">
          <input
            type="search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={T.searchPlaceholder}
            aria-label={T.searchLabel}
          />
        </div>
        <p className="hint">{T.searchHint}</p>
        {repos?.length === 0 && <p className="hint">{T.nothing}</p>}
        {repos && repos.length > 0 && (
          <ul className="repo-list">
            {repos.map((r) => (
              <RepoRow key={r.id} api={api} repo={r} installed={installed} running={running} onStart={start} />
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}

/** What this machine has to run models on: the CPU, memory, each GPU and the backend lair uses. */
function HardwarePanel({ hw }: { hw: Hardware | null }) {
  if (!hw) return <p className="hw-line">{T.reading}</p>;
  return (
    <div className="hw-panel">
      <p className="hw-line">
        {hw.cpu || "CPU"}
        <span className="tag">{fmt(T.cores, { n: hw.cores })}</span>
        {hw.ram > 0 && <span className="tag">{(hw.ram_free > 0 ? fmt(T.free, { free: gb(hw.ram_free), total: gb(hw.ram) }) : gb(hw.ram)) + T.ram}</span>}
        <span className={`tag${hw.backend === "cpu" ? "" : " is-on"}`}>{T.runsOn[hw.backend]}</span>
      </p>
      {hw.gpus.length === 0 && <p className="hw-line">{T.noGpu}</p>}
      {hw.gpus.map((g, i) => (
        <p className="hw-line" key={i}>
          {g.name}
          <span className="tag">{(g.free > 0 && g.free < g.total ? fmt(T.free, { free: gb(g.free), total: gb(g.total) }) : gb(g.total)) + T.vram}</span>
        </p>
      ))}
      {hw.wsl && hw.backend === "cpu" && <p className="hint">{T.wsl}</p>}
    </div>
  );
}

function FileTags({ file, vision, thinks }: { file: HubFile; vision?: boolean; thinks?: boolean }) {
  return (
    <ModelTags name={file.name} size={file.size} tps={file.tps} thinks={thinks} vision={vision}>
      {(file.parts ?? 1) > 1 && <span className="tag">{fmt(T.parts, { n: file.parts! })}</span>}
      <span className={`tag fit-${file.fit}`} title={FIT[file.fit].hint}>
        {FIT[file.fit].label}
      </span>
    </ModelTags>
  );
}

function DownloadButton({ file, running, onStart }: { file: HubFile; running?: Download; onStart: () => void }) {
  if (file.installed) return <span className="badge">{T.installed}</span>;
  if (running) return <span className="hint">{Math.round((running.done / (running.total || 1)) * 100)}%</span>;
  return (
    <button className={file.fit === "no" ? "ghost" : "solid"} onClick={onStart} title={FIT[file.fit].hint}>
      {T.download}
    </button>
  );
}

function RepoRow({
  api,
  repo,
  installed,
  running,
  onStart,
}: {
  api: Api;
  repo: HubRepo;
  installed: number;
  running: (repo: string, file: string) => Download | undefined;
  onStart: (repo: string, file: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [files, setFiles] = useState<{ files: HubFile[]; pick: string | null } | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    api.hubFiles(repo.id).then(setFiles, (e) => setError((e as Error).message));
  }, [api, repo.id, open, installed]);

  const models = files?.files.filter((f) => !f.mmproj) ?? [];
  const vision = files?.files.some((f) => f.mmproj);

  return (
    <li>
      <button className="repo-head" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <span className="skill-name">{repo.id}</span>
        <span className="skill-desc">{fmt(T.downloadCount, { n: repo.downloads })}</span>
      </button>
      {open && (
        <div className="repo-files">
          {error && <p className="error">{error}</p>}
          {!files && !error && <p className="hint">{T.listing}</p>}
          {files && models.length === 0 && <p className="hint">{T.noFiles}</p>}
          <ul className="skill-list">
            {models.map((f) => (
              <li key={f.name}>
                <div className="skill-main">
                  <span className="skill-name">
                    {f.name}
                    {f.name === files?.pick && <span className="badge is-live">{T.recommended}</span>}
                  </span>
                  <FileTags file={f} vision={vision} />
                </div>
                <div className="skill-actions">
                  <DownloadButton file={f} running={running(repo.id, f.name)} onStart={() => onStart(repo.id, f.name)} />
                </div>
              </li>
            ))}
          </ul>
        </div>
      )}
    </li>
  );
}
