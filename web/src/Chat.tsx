import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import {
  AUTO,
  AuthError,
  ConnectionLost,
  type Api,
  type Conversation,
  type Edit,
  type Effort,
  type FileTypes,
  type Hardware,
  type MemoryHit,
  type ModelInfo,
  type Ref,
  type UploadedFile,
} from "./api";
import { BrandMark } from "./Brand";
import { Composer, type Pending } from "./Composer";
import { ContextMeter, ModelChip } from "./Controls";
import { Hud } from "./Hud";
import { bareName, displayName, isEffort } from "./models";
import { failed, Orb, recovered, settle, token, toolDone, toolStarted, typed, type OrbSignal } from "./Orb";
import { load, save } from "./storage";
import { buildTelemetry } from "./telemetry";
import { Turns } from "./Turns";
import { addCall, addText, emptyReply, fromStored, setResult, snapshot, type Turn } from "./parts";
import { pick } from "./i18n";

const T = pick({
  en: {
    failed: "Couldn't answer: ",
    lost: "Lost the connection to lair. What was generated is saved; waiting for the server to come back…",
    gone: "lair stopped answering. Check that the server is running and reload the page.",
    workspace: "Local Workspace",
    openSidebar: "Open sidebar",
    models: "Models",
    newChat: "New chat",
    headline: "Your own AI, on your own metal.",
    agentHint: "Lets the model use tools: workspace files, the shell, the web and your chats. Risky actions ask you first.",
    agent: "Agent",
    chose: (m: string, why: string) => `Auto chose ${m}: ${why}.`,
    recalled: (n: string) => `Recalled from ${n}`,
    undone: (paths: string[]) => `Undid the agent's edits to ${paths.join(", ")}.`,
    undoFailed: "Undo stopped: ",
    noBigger: (m: string) => `No chat model is bigger than ${m}.`,
    localModels: (n: number) => `${n} local ${n === 1 ? "model" : "models"}`,
    nodes: (n: number) => `${n} tailnet ${n === 1 ? "node" : "nodes"}`,
    threads: (n: number) => `${n} ${n === 1 ? "thread" : "threads"}`,
    backend: { cuda: "CUDA", vulkan: "Vulkan", metal: "Metal", cpu: "CPU" },
    starters: [
      { label: "Review a file in workspace", prompt: "List the workspace files and review the most recent one for bugs or improvements." },
      { label: "Compare models on this GPU", prompt: "Which model installed on this machine is best for coding vs quick answers, and why?" },
      { label: "Search past chats with @", prompt: "Summarize what we decided in @ " },
    ],
  },
  pt: {
    failed: "Não foi possível responder: ",
    lost: "A conexão com o lair caiu. O que já foi gerado está salvo; esperando o servidor voltar…",
    gone: "O lair não voltou a responder. Confira se o servidor está rodando e recarregue a página.",
    workspace: "Espaço Local",
    openSidebar: "Abrir barra lateral",
    models: "Modelos",
    newChat: "Nova conversa",
    headline: "Sua própria IA, no seu próprio hardware.",
    agentHint: "Deixa o modelo usar ferramentas: arquivos do workspace, shell, web e suas conversas. Ações arriscadas pedem aprovação.",
    agent: "Agente",
    chose: (m: string, why: string) => `O Auto escolheu ${m}: ${why}.`,
    recalled: (n: string) => `Lembrado de ${n}`,
    undone: (paths: string[]) => `Desfeitas as edições do agente em ${paths.join(", ")}.`,
    undoFailed: "O desfazer parou: ",
    noBigger: (m: string) => `Nenhum modelo de chat é maior que ${m}.`,
    localModels: (n: number) => `${n} ${n === 1 ? "modelo local" : "modelos locais"}`,
    nodes: (n: number) => `${n} ${n === 1 ? "nó tailnet" : "nós tailnet"}`,
    threads: (n: number) => `${n} ${n === 1 ? "thread" : "threads"}`,
    backend: { cuda: "CUDA", vulkan: "Vulkan", metal: "Metal", cpu: "CPU" },
    starters: [
      { label: "Revisar um arquivo no workspace", prompt: "Liste os arquivos do workspace e revise o mais recente em busca de bugs ou melhorias." },
      { label: "Comparar modelos nesta GPU", prompt: "Qual modelo instalado nesta máquina é melhor para código vs respostas rápidas, e por quê?" },
      { label: "Buscar conversas com @", prompt: "Resuma o que decidimos em @ " },
    ],
  },
});

type Props = {
  api: Api;
  models: ModelInfo[];
  fileTypes: FileTypes;
  /** The server's reasoning level, used until the user picks one for this conversation. */
  defaultEffort: Effort;
  hardware: Hardware | null;
  peerCount: number;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  chatTitle: string | null;
  /** Opens another conversation in place. */
  onOpen: (id: string) => void;
  /** `null` for a new conversation, created on the first message. */
  conversationId: string | null;
  conversations: Conversation[];
  signal: RefObject<OrbSignal>;
  onCreated: (id: string) => void;
  onTurnEnd: () => void;
  onNew: () => void;
  onAuthLost: () => void;
  /** Opens the privacy settings: what left this machine and what the agent did. */
  onPrivacy: () => void;
  /** Opens the place to download more models. */
  onMoreModels?: () => void;
  /** Changes when the set of models on disk changed. */
  modelsKey?: number;
};

export function Chat({
  api,
  models: initialModels,
  fileTypes,
  defaultEffort,
  hardware,
  peerCount,
  sidebarOpen,
  onToggleSidebar,
  chatTitle,
  onOpen,
  conversationId,
  conversations,
  signal,
  onCreated,
  onTurnEnd,
  onNew,
  onAuthLost,
  onPrivacy,
  onMoreModels,
  modelsKey,
}: Props) {
  const [models, setModels] = useState(initialModels);
  const [model, setModel] = useState(() => {
    const saved = load("model");
    return (initialModels.find((m) => m.id === saved) ?? initialModels.find((m) => m.loaded) ?? initialModels[0]).id;
  });
  const [effort, setEffort] = useState<Effort | null>(() => {
    const saved = load("effort");
    return isEffort(saved) ? saved : null;
  });
  const [agent, setAgent] = useState(false);
  const [turns, setTurns] = useState<Turn[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [tokens, setTokens] = useState(0);
  const [last, setLast] = useState<{ model: string; tps: number } | null>(null);
  const [route, setRoute] = useState<{ id: string; why: string } | null>(null);
  const [recalled, setRecalled] = useState<MemoryHit[]>([]);
  const [seed, setSeed] = useState<{ text: string; nonce: number } | null>(null);
  const [edits, setEdits] = useState<Edit[]>([]);
  const [note, setNote] = useState<string | null>(null);
  const conv = useRef(conversationId);
  const abort = useRef<AbortController | null>(null);
  const log = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  const alive = useRef(true);
  useEffect(() => () => void (alive.current = false), []);

  const current = models.find((m) => m.id === model) ?? models[0];
  const answered = models.find((m) => m.id === last?.model);
  const nameOf = (id: string) => {
    const m = models.find((m) => m.id === id);
    return m ? displayName(m) : bareName(id);
  };
  const active = turns.length > 0;
  const refreshEdits = () => {
    if (conv.current) api.checkpoints(conv.current).then((e) => alive.current && setEdits(e), () => {});
  };
  // Busy: the agent may be about to touch the same files.
  const undoable = new Map(busy ? [] : edits.map((e, i) => [e.call, edits.length - i]));
  const lastPrompt = [...turns].reverse().find((t): t is Extract<Turn, { role: "user" }> => t.role === "user");
  useEffect(() => () => abort.current?.abort(), []);
  useEffect(() => save("model", model), [model]);
  useEffect(() => {
    if (modelsKey) api.models().then(setModels, () => {});
  }, [api, modelsKey]);
  useEffect(() => save("effort", effort ?? ""), [effort]);

  useEffect(() => {
    if (!conversationId) return;
    api.read(conversationId).then(
      ({ conversation: c, messages }) => {
        setTurns(fromStored(messages));
        if (c.model && initialModels.some((m) => m.id === c.model)) setModel(c.model);
        if (c.effort) setEffort(c.effort);
        setAgent(c.agent);
        refreshEdits();
      },
      (e) => (e instanceof AuthError ? onAuthLost() : onNew()),
    );
  }, []);

  useLayoutEffect(() => {
    const el = log.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  }, [turns]);

  async function send(text: string, refs: Ref[], files: Pending[], using = model) {
    if (busy) return;
    const ctl = new AbortController();
    abort.current = ctl;
    pinned.current = true;
    setError(null);
    setRoute(null);
    setRecalled([]);
    setNote(null);
    recovered(signal.current);
    setBusy(true);
    const before: Turn[] = [
      ...turns,
      {
        role: "user",
        content: text,
        refs,
        attachments: files.map(({ file, image }) => ({
          name: file.name,
          image,
          src: image ? URL.createObjectURL(file) : undefined,
        })),
      },
    ];
    const reply = emptyReply();
    const show = () => setTurns([...before, snapshot(reply)]);
    show();
    let thinkStart = 0;
    try {
      if (!conv.current) {
        conv.current = (await api.create({ model: using, effort, agent })).id;
        onCreated(conv.current);
      }
      const attachments: UploadedFile[] = [];
      for (const { file } of files) attachments.push(await api.uploadFile(file));
      const sig = signal.current;
      await api.turn(
        conv.current,
        { content: text, refs: refs.map((r) => r.id), model: using, effort: effort ?? undefined, agent, attachments },
        ctl.signal,
        (e) => {
          switch (e.event) {
            case "skill":
              reply.skill = e.data;
              break;
            case "thinking":
              thinkStart ||= performance.now();
              reply.reasoning += e.data.text;
              token(sig, true);
              break;
            case "answer":
              if (thinkStart && reply.thinkMs === undefined) reply.thinkMs = performance.now() - thinkStart;
              addText(reply, e.data.text);
              token(sig, false);
              break;
            case "tool_call":
              addCall(reply, e.data, e.data.needs_approval);
              toolStarted(sig, e.data.needs_approval);
              break;
            case "tool_result":
              setResult(reply, e.data);
              toolDone(sig);
              break;
            case "model":
              setRoute(e.data);
              return;
            case "recalled":
              setRecalled(e.data.notes);
              return;
            case "done":
              setTokens(e.data.tokens ?? 0);
              if (e.data.model) setLast({ model: e.data.model, tps: e.data.tps ?? 0 });
              return;
          }
          show();
        },
      );
    } catch (e) {
      if (e instanceof AuthError) return onAuthLost();
      failed(signal.current);
      if (reply.parts.length === 0 && !reply.reasoning) setTurns(before);
      if (e instanceof ConnectionLost) recover();
      else if (!ctl.signal.aborted) setError(T.failed + (e as Error).message);
    } finally {
      settle(signal.current);
      setBusy(false);
      abort.current = null;
      onTurnEnd();
      refreshEdits();
      api.models().then(setModels, () => {});
    }
  }

  /** `/undo N`: reverts the agent's last `n` file edits in this chat, newest first. */
  async function undo(n: number) {
    if (!conv.current || busy || n < 1) return;
    try {
      const r = await api.undo(conv.current, n);
      setNote(r.undone.length ? T.undone([...new Set(r.undone.map((e) => e.path))]) : null);
      setError(r.error && T.undoFailed + r.error);
    } catch (e) {
      setError(T.undoFailed + (e as Error).message);
    }
    refreshEdits();
  }

  /** `/escalate`: the last prompt again, on the biggest model there is, here or on a peer. */
  async function escalate() {
    if (!lastPrompt || busy) return;
    try {
      const { model: bigger } = await api.escalate(model);
      setModel(bigger);
      await send(lastPrompt.content, lastPrompt.refs ?? [], [], bigger);
    } catch (e) {
      if (e instanceof AuthError) return onAuthLost();
      setError(T.noBigger(nameOf(model)));
    }
  }

  async function recover() {
    setError(T.lost);
    for (let tries = 0; alive.current && tries < 90; tries++) {
      try {
        setModels(await api.models());
        if (conv.current) setTurns(fromStored((await api.read(conv.current)).messages));
        setError(null);
        recovered(signal.current);
        onTurnEnd();
        return;
      } catch {
        failed(signal.current);
        await new Promise((r) => setTimeout(r, 2000));
      }
    }
    if (alive.current) setError(T.gone);
  }

  const telemetry = buildTelemetry(hardware, models, peerCount, T);

  const composer = (
    <Composer
      api={api}
      conversations={conversations}
      current={conv.current}
      busy={busy}
      seed={seed}
      onSend={send}
      vision={!!current.vision}
      fileTypes={fileTypes}
      onType={() => typed(signal.current)}
      onStop={() => abort.current?.abort()}
      tools={
        <>
          <button
            type="button"
            className={`chip agent-toggle${agent ? " is-on" : ""}`}
            aria-pressed={agent}
            title={T.agentHint}
            onClick={() => setAgent((a) => !a)}
          >
            <span className={`led${agent ? " is-ok" : ""}`} aria-hidden />
            <span>{T.agent}</span>
          </button>
          <span className="tools-gap" />
          <ContextMeter used={tokens} size={(answered ?? current).ctx ?? 0} />
          <ModelChip
            models={models}
            value={model}
            onChange={setModel}
            effort={effort ?? defaultEffort}
            onEffort={setEffort}
            disabled={busy}
            onMore={onMoreModels}
          />
        </>
      }
    />
  );

  return (
    <main className={`chat${active ? "" : " is-empty"}`}>
      <header className="topbar">
        <div className="topbar-left">
          {!sidebarOpen && (
            <>
              <button
                type="button"
                className="icon-btn"
                aria-label={T.openSidebar}
                title={T.openSidebar}
                onClick={onToggleSidebar}
              >
                <svg viewBox="0 0 24 24" aria-hidden>
                  <rect x="3" y="4" width="18" height="16" rx="2.5" />
                  <path d="M9 4v16" />
                </svg>
              </button>
              <button type="button" className="brand-home is-compact" onClick={onNew}>
                <BrandMark size={20} />
                <span className="wordmark">lair</span>
              </button>
              <span className="topbar-sep" aria-hidden />
            </>
          )}
          <span className="topbar-title">{active ? chatTitle || T.workspace : T.workspace}</span>
        </div>
        <div className="topbar-right">
          {active && (
            <button type="button" className="topbar-btn" onClick={onNew}>
              <svg viewBox="0 0 24 24" aria-hidden>
                <path d="M12 5v14M5 12h14" />
              </svg>
              <span>{T.newChat}</span>
            </button>
          )}
          {onMoreModels && (
            <button type="button" className="topbar-btn" onClick={onMoreModels}>
              <svg viewBox="0 0 24 24" aria-hidden>
                <path d="M12 3L3 8l9 5 9-5-9-5Z" />
                <path d="M3 13l9 5 9-5" />
                <path d="M3 18l9 5 9-5" />
              </svg>
              <span>{T.models}</span>
            </button>
          )}
        </div>
      </header>

      {active ? (
        <>
          <div
            className="log"
            ref={log}
            onScroll={(e) => {
              const el = e.currentTarget;
              pinned.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
            }}
          >
            <Turns
              turns={turns}
              live={busy}
              loading={!current.loaded && current.id !== AUTO && current.id}
              fileUrl={api.fileUrl}
              onDecide={(id, allow, always) => api.approve(id, { allow, always }).catch((e) => setError((e as Error).message))}
              undoable={undoable}
              onUndo={undo}
              onOpen={onOpen}
            />
            {note && <p className="hint turn-note">{note}</p>}
            {route && <p className="hint turn-note">{T.chose(nameOf(route.id), route.why)}</p>}
            {recalled.length > 0 && (
              <p className="hint turn-note" title={recalled.map((n) => n.text).join("\n\n")}>
                {T.recalled([...new Set(recalled.map((n) => n.title || n.ref))].join(", "))}
              </p>
            )}
            {error && (
              <p className="error" role="alert">
                {error}
              </p>
            )}
          </div>
          <div className="composer-dock">
            {composer}
            <Hud
              api={api}
              model={answered ?? current}
              tps={last?.tps ?? 0}
              edits={edits}
              busy={busy}
              onUndo={undo}
              onEscalate={lastPrompt && escalate}
              onPrivacy={onPrivacy}
            />
          </div>
        </>
      ) : (
        <div className="hero">
          <div className="hero-inner">
            <Orb signal={signal} />
            <h1 className="hero-title">{T.headline}</h1>
            {telemetry.length > 0 && (
              <p className="telemetry" aria-label="Hardware summary">
                {telemetry.map((seg, i) => (
                  <span key={i} className="telemetry-seg">
                    {i > 0 && <span className="telemetry-div" aria-hidden>|</span>}
                    {seg}
                  </span>
                ))}
              </p>
            )}
            {composer}
            <div className="starters" role="group">
              {T.starters.map((s) => (
                <button
                  key={s.label}
                  type="button"
                  className="starter"
                  onClick={() => setSeed({ text: s.prompt, nonce: Date.now() })}
                >
                  {s.label}
                </button>
              ))}
            </div>
            {error && (
              <p className="error" role="alert">
                {error}
              </p>
            )}
          </div>
        </div>
      )}
    </main>
  );
}
