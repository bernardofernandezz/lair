import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import {
  AUTO,
  AuthError,
  ConnectionLost,
  type Api,
  type Change,
  type Conversation,
  type Edit,
  type Effort,
  type FileTypes,
  type Hardware,
  type MemoryHit,
  type ModelInfo,
  type Ref,
  type Status,
  type UploadedFile,
  type WorkspaceInfo,
} from "./api";
import { folderOf, WorkspaceCard } from "./agent/WorkspaceCard";
import { ChangesContext, rejection, type Changes } from "./agent/DiffView";
import { isAgentMode, ModeSwitch, type AgentMode } from "./agent/ModeSwitch";
import { TasksPanel } from "./agent/TasksPanel";
import { Composer, type Pending } from "./Composer";
import { ContextMeter, ModelChip } from "./Controls";
import { Hud } from "./Hud";
import { bareName, displayName, isEffort } from "./models";
import { failed, Orb, recovered, settle, token, toolDone, toolStarted, typed, type OrbSignal } from "./Orb";
import { load, save } from "./storage";
import { buildTelemetry } from "./telemetry";
import { Turns } from "./Turns";
import { addCall, addText, emptyReply, fromStored, setResult, snapshot, type Turn } from "./parts";
import { currentLocale, fmt, messages } from "./i18n";
import { Voice, VOICE_STYLE, type VoiceSink } from "./voice/Voice";

const T = messages("chat");
const C = messages("code");
const K = messages("tasks");

/** What the model reads when the user approves its plan; the plan itself is the turn before. */
const APPROVED = "The plan is approved. Carry it out now, step by step, marking each step done with update_plan.";

export type Mode = "chat" | "code";

/** The empty state's greeting for the hour it is here. */
const greeting = (hour = new Date().getHours()) =>
  hour >= 5 && hour < 12 ? T.greeting.morning : hour >= 12 && hour < 18 ? T.greeting.afternoon : T.greeting.evening;

const ICONS: Record<string, string> = {
  summarize: "M7 4.5h7l4.5 4.5v10a1.5 1.5 0 0 1-1.5 1.5H7A1.5 1.5 0 0 1 5.5 19V6A1.5 1.5 0 0 1 7 4.5zM9 12h6M9 15.5h4",
  recall: "M4.5 12a7.5 7.5 0 1 0 2.2-5.3M4.5 4.5v3.5H8M12 8v4.5l3 2",
  compare: "M4 19.5h16M7 16.5V11M12 16.5V6M17 16.5v-3.5",
  map: "M9 4.5 3.5 6.5v13L9 17.5l6 2 5.5-2v-13L15 6.5l-6-2zM9 4.5v13M15 6.5v13",
  review: "M4 12s3-6.5 8-6.5 8 6.5 8 6.5-3 6.5-8 6.5S4 12 4 12zM12 14.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5z",
  tests: "M9.5 4.5h5M10.5 4.5v5L5.5 18a1.5 1.5 0 0 0 1.3 2.2h10.4a1.5 1.5 0 0 0 1.3-2.2l-5-8.5v-5M8 14.5h8",
  todos: "M9 6.5h10.5M9 12h10.5M9 17.5h10.5M4.5 6.5l1 1 2-2M4.5 12l1 1 2-2M4.5 17.5l1 1 2-2",
  readme: "M5.5 5A1.5 1.5 0 0 1 7 3.5h7l4.5 4.5v11A1.5 1.5 0 0 1 17 20.5H7A1.5 1.5 0 0 1 5.5 19zM9 12h6M9 15.5h6M9 8.5h2",
  improve: "M12 3.5v3M12 17.5v3M3.5 12h3M17.5 12h3M6 6l2 2M16 16l2 2M6 18l2-2M16 8l2-2",
};
ICONS.lint = ICONS.tests;
ICONS.testsFind = ICONS.tests;

type Suggestion = { label: string; hint: string; prompt: string };

/** The project's three tasks (`/lair/v1/workspace`) in the UI's language; null until the folder was looked at. */
function projectTasks(ws: WorkspaceInfo | null): Record<string, Suggestion> | null {
  const tasks = ws?.project?.suggestions;
  if (!tasks?.length) return null;
  const out: Record<string, Suggestion> = {};
  for (const { key, arg } of tasks) {
    const k = (key === "tests" && !arg ? "testsFind" : key) as keyof typeof C.tasks;
    const m = C.tasks[k];
    if (m) out[k] = { label: fmt(m.label, { arg }), hint: fmt(m.hint, { arg }), prompt: fmt(m.prompt, { arg }) };
  }
  return out;
}

/** Three starting points under the empty composer; picking one fills the composer, it doesn't send. */
function Suggestions({ items, onPick }: { items: Record<string, Suggestion>; onPick: (prompt: string) => void }) {
  return (
    <div className="suggestions" role="group" aria-label={T.suggestionsLabel}>
      {Object.keys(items).map((k) => {
        const s = items[k];
        return (
          <button key={k} type="button" className="suggestion" onClick={() => onPick(s.prompt)}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d={ICONS[k]} />
            </svg>
            <span className="suggestion-label">{s.label}</span>
            <span className="suggestion-hint">{s.hint}</span>
          </button>
        );
      })}
    </div>
  );
}

type Props = {
  api: Api;
  models: ModelInfo[];
  fileTypes: FileTypes;
  /** The server's reasoning level, used until the user picks one for this conversation. */
  defaultEffort: Effort;
  hardware: Hardware | null;
  peerCount: number;
  /** Chat talks with a model; code lets it use tools on the workspace (the conversation's `agent` flag). */
  mode: Mode;
  /** A saved conversation opened in the other mode. */
  onMode: (m: Mode) => void;
  status: Status | null;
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
  /** The project folder a new Code conversation opens in; null: lair's workspace. */
  folder: string | null;
  /** Asks for another folder (a new conversation only: a saved one keeps its own). */
  onPickFolder: () => void;
  /** The folder can't be opened: new conversations go back to lair's workspace. */
  onFolderGone: () => void;
};

export function Chat({
  api,
  models: initialModels,
  fileTypes,
  defaultEffort,
  hardware,
  peerCount,
  mode,
  onMode,
  status,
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
  folder,
  onPickFolder,
  onFolderGone,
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
  const agent = mode === "code";
  const [agentMode, setAgentMode] = useState<AgentMode>(() => {
    const saved = load("agentMode");
    return isAgentMode(saved) ? saved : "agent";
  });
  // A plan-mode turn ended with a plan the user can approve.
  const [planReady, setPlanReady] = useState(false);
  const [tasksOpen, setTasksOpen] = useState(false);
  const [ws, setWs] = useState<WorkspaceInfo | null>(null);
  const [cardOpen, setCardOpen] = useState(false);
  const [turns, setTurns] = useState<Turn[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [tokens, setTokens] = useState(0);
  const [last, setLast] = useState<{ model: string; tps: number } | null>(null);
  const [route, setRoute] = useState<{ id: string; why: string; step?: boolean } | null>(null);
  const [recalled, setRecalled] = useState<MemoryHit[]>([]);
  const [seed, setSeed] = useState<{ text: string; nonce: number; append?: boolean } | null>(null);
  const [edits, setEdits] = useState<Edit[]>([]);
  const [files, setFiles] = useState<Change[]>([]);
  // Bumped when files may have changed, so open diffs read again.
  const [version, setVersion] = useState(0);
  const [note, setNote] = useState<string | null>(null);
  // Voice mode: turns get the voice style, and the voice control hears what each turn does.
  const [voiceOn, setVoiceOn] = useState(false);
  const voice = useRef<VoiceSink | null>(null);
  const conv = useRef(conversationId);
  const abort = useRef<AbortController | null>(null);
  const log = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  const alive = useRef(true);
  // Set again on mount: StrictMode runs the cleanup once in development before the real mount.
  useEffect(() => {
    alive.current = true;
    return () => void (alive.current = false);
  }, []);

  const current = models.find((m) => m.id === model) ?? models[0];
  const answered = models.find((m) => m.id === last?.model);
  const nameOf = (id: string) => {
    const m = models.find((m) => m.id === id);
    return m ? displayName(m) : bareName(id);
  };
  const active = turns.length > 0;
  /** The folder card: the conversation's own folder once it exists, else the one picked for it. A picked folder
   *  that's gone falls back to lair's workspace, saying why. */
  const refreshWs = () => {
    if (!agent) return;
    const keep = (w: WorkspaceInfo) => alive.current && setWs(w);
    api.workspace(conv.current ? { conv: conv.current } : { path: folder }).then(keep, (e) => {
      if (e instanceof AuthError) return;
      setError((e as Error).message);
      // A TypeError is the connection's, and says nothing about the folder.
      if (folder && !conv.current && !(e instanceof TypeError)) onFolderGone();
      else api.workspace().then(keep, () => {});
    });
  };
  const refreshEdits = () => {
    const id = conv.current;
    if (id) api.checkpoints(id).then((e) => alive.current && setEdits(e), () => {});
    // In either mode: a conversation being loaded may turn out to be a Code one.
    if (id) api.changes(id).then((f) => alive.current && setFiles(f), () => {});
    setVersion((v) => v + 1);
    refreshWs();
  };
  useEffect(refreshWs, [api, agent, folder]);
  // Busy: the agent may be about to touch the same files.
  const undoable = new Map(busy ? [] : edits.map((e, i) => [e.call, edits.length - i]));
  const lastPrompt = [...turns].reverse().find((t): t is Extract<Turn, { role: "user" }> => t.role === "user");
  useEffect(() => () => abort.current?.abort(), []);
  useEffect(() => save("model", model), [model]);
  useEffect(() => {
    if (modelsKey) api.models().then(setModels, () => {});
  }, [api, modelsKey]);
  useEffect(() => save("effort", effort ?? ""), [effort]);
  useEffect(() => save("agentMode", agentMode), [agentMode]);

  useEffect(() => {
    if (!conversationId) return;
    api.read(conversationId).then(
      ({ conversation: c, messages }) => {
        setTurns(fromStored(messages));
        if (c.model && initialModels.some((m) => m.id === c.model)) setModel(c.model);
        if (c.effort) setEffort(c.effort);
        onMode(c.agent ? "code" : "chat");
        refreshEdits();
      },
      (e) => (e instanceof AuthError ? onAuthLost() : onNew()),
    );
  }, []);

  useLayoutEffect(() => {
    const el = log.current;
    if (el && pinned.current) el.scrollTop = el.scrollHeight;
  }, [turns]);

  async function send(text: string, refs: Ref[], files: Pending[], using = model, as = agentMode) {
    if (busy) return;
    const planning = agent && as === "plan";
    let finished = false;
    setPlanReady(false);
    const ctl = new AbortController();
    abort.current = ctl;
    pinned.current = true;
    setSeed(null);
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
    const started = performance.now();
    try {
      if (!conv.current) {
        conv.current = (await api.create({ model: using, effort, agent, workspace: agent && folder ? folder : undefined })).id;
        onCreated(conv.current);
      }
      const attachments: UploadedFile[] = [];
      for (const { file } of files) attachments.push(await api.uploadFile(file));
      const sig = signal.current;
      await api.turn(
        conv.current,
        { content: text, refs: refs.map((r) => r.id), model: using, effort: effort ?? undefined, agent, plan: planning, attachments, system: voiceOn ? VOICE_STYLE : undefined },
        ctl.signal,
        (e) => {
          // Auto mode answers for the user, so no one is asked: not by a card, nor aloud.
          if (e.event === "tool_call" && agent && as === "auto" && e.data.needs_approval) {
            approveSoon(e.data.id);
            e = { ...e, data: { ...e.data, needs_approval: false } };
          }
          voice.current?.event(e);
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
              reply.workMs = performance.now() - started;
              setResult(reply, e.data);
              toolDone(sig);
              break;
            case "model":
              setRoute(e.data);
              return;
            case "routed":
              setRoute({ ...e.data, step: true });
              return;
            case "recalled":
              setRecalled(e.data.notes);
              return;
            case "compacted":
              setTokens(e.data.tokens);
              setNote(T.compacted);
              return;
            case "receipt":
              reply.receipt = e.data;
              break;
            case "done":
              finished = true;
              setTokens(e.data.tokens ?? 0);
              if (e.data.model) setLast({ model: e.data.model, tps: e.data.tps ?? 0 });
              reply.workMs = performance.now() - started;
              break;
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
      voice.current?.end();
      settle(signal.current);
      setBusy(false);
      if (planning && finished && alive.current) setPlanReady(true);
      abort.current = null;
      onTurnEnd();
      refreshEdits();
      api.models().then(setModels, () => {});
    }
  }

  /** Allows a call the server may not be waiting on yet, so it tries again briefly. */
  function approveSoon(id: string, tries = 20) {
    api.approve(id, { allow: true }).catch(() => tries > 0 && setTimeout(() => approveSoon(id, tries - 1), 50));
  }

  /** Approve plan: from now on the agent acts, starting with the plan it just made. */
  function approvePlan() {
    setAgentMode("agent");
    setPlanReady(false);
    send(APPROVED, [], [], model, "agent");
  }

  /** Runs the draft as a background task on this conversation's folder; the Tasks panel follows it. */
  function runInBackground(text: string): Promise<boolean> {
    setError(null);
    return api.startTask({ prompt: text, folder: ws?.path, model, effort: effort ?? undefined }).then(
      () => (setNote(K.started), setTasksOpen(true), true),
      (e) => (setError((e as Error).message), false),
    );
  }

  /** `/undo N`: reverts the agent's last `n` file edits in this chat, newest first. */
  async function undo(n: number) {
    if (!conv.current || busy || n < 1) return;
    try {
      const r = await api.undo(conv.current, n);
      setNote(r.undone.length ? fmt(T.undone, { paths: [...new Set(r.undone.map((e) => e.path))].join(", ") }) : null);
      setError(r.error && T.undoFailed + r.error);
    } catch (e) {
      setError(T.undoFailed + (e as Error).message);
    }
    refreshEdits();
  }

  /** The context meter's action: older turns become one summary, so the next reply has room. */
  async function compact() {
    if (!conv.current || busy) return;
    setBusy(true);
    try {
      const r = await api.compact(conv.current);
      if (r.compacted) {
        setTokens(r.compacted.tokens);
        setNote(T.compacted);
      }
    } catch (e) {
      if (e instanceof AuthError) return onAuthLost();
      setError(T.failed + (e as Error).message);
    } finally {
      setBusy(false);
    }
  }

  /** Puts a file back as it was before this chat changed it. */
  async function revert(path: string) {
    if (!conv.current) return;
    await api.revert(conv.current, path);
    refreshEdits();
  }

  /** How tool cards read and take back this chat's changes. */
  const changes: Changes | null = agent
    ? {
        load: (call) => (conv.current ? api.change(conv.current, call) : Promise.reject(new Error("no conversation"))),
        reject: async (call, h) => {
          if (!conv.current) return;
          await api.reject(conv.current, rejection(call, h));
          refreshEdits();
        },
        version,
        files,
      }
    : null;

  /** `/escalate`: the last prompt again, on the biggest model there is, here or on a peer. */
  async function escalate() {
    if (!lastPrompt || busy) return;
    try {
      const { model: bigger } = await api.escalate(model);
      setModel(bigger);
      await send(lastPrompt.content, lastPrompt.refs ?? [], [], bigger);
    } catch (e) {
      if (e instanceof AuthError) return onAuthLost();
      setError(fmt(T.noBigger, { model: nameOf(model) }));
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

  const telemetry = buildTelemetry(hardware, models, peerCount, {
    backend: T.backend,
    threads: (n) => fmt(T.threads, { n }),
    localModels: (n) => fmt(T.localModels, { n }),
    nodes: (n) => fmt(T.nodes, { n }),
  });

  const seedWith = (text: string, append = false) => setSeed({ text, nonce: Date.now(), append });
  const folderName = ws ? folderOf(ws.path) : "";
  // Only a conversation not created yet can move to another folder.
  const canPick = agent && !conv.current && !busy;
  const tasks = agent ? projectTasks(ws) : null;
  const ctxSize = (answered ?? current).ctx ?? 0;
  const title = chatTitle || (agent ? C.newThread : T.newChat);

  const composer = (
    <Composer
      api={api}
      conversations={conversations}
      current={conv.current}
      busy={busy}
      seed={seed}
      onSend={send}
      placeholder={agent ? C.placeholder : undefined}
      vision={!!current.vision}
      fileTypes={fileTypes}
      onType={() => typed(signal.current)}
      onStop={() => abort.current?.abort()}
      onBackground={agent ? runInBackground : undefined}
      tools={
        <>
          {agent && <ModeSwitch value={agentMode} onChange={setAgentMode} disabled={busy} />}
          <Voice
            api={api}
            lang={currentLocale()}
            busy={busy}
            sink={voice}
            signal={signal}
            context={() => {
              const reply = [...turns].reverse().find((t) => t.role === "assistant");
              const last = reply?.role === "assistant" ? reply.parts.map((p) => (p.kind === "text" ? p.text : "")).join("") : "";
              return { last, words: folderName };
            }}
            onDraft={(text) => seedWith(text, true)}
            onSend={(text) => void send(text, [], [])}
            onStop={() => abort.current?.abort()}
            onDecide={(id, allow, always) => api.approve(id, { allow, always }).catch((e) => setError((e as Error).message))}
            onHandsFree={setVoiceOn}
          />
          <ContextMeter used={tokens} size={(answered ?? current).ctx ?? 0} onCompact={busy ? undefined : compact} />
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

  const errorLine = error && (
    <p className="error" role="alert">
      {error}
    </p>
  );

  return (
    <main className={`chat is-${mode}${active ? "" : " is-empty"}`}>
      <header className="main-head">
        <div className="main-head-left">
          {!sidebarOpen && (
            <>
              <button type="button" className="icon-btn" aria-label={T.openSidebar} title={T.openSidebar} onClick={onToggleSidebar}>
                <svg viewBox="0 0 24 24" aria-hidden>
                  <rect x="3" y="4" width="18" height="16" rx="2.5" />
                  <path d="M9 4v16" />
                </svg>
              </button>
              <button type="button" className="icon-btn" aria-label={T.newChat} title={T.newChat} onClick={onNew}>
                <svg viewBox="0 0 24 24" aria-hidden>
                  <path d="M12 5v14M5 12h14" />
                </svg>
              </button>
            </>
          )}
          {(active || agent) && (
            <nav className="crumbs" aria-label={T.breadcrumb}>
              {agent && folderName && (
                <>
                  {canPick ? (
                    <button type="button" className="crumb crumb-btn" title={`${ws?.path}\n${C.changeFolder}`} onClick={onPickFolder}>
                      {folderName}
                    </button>
                  ) : (
                    <span className="crumb" title={ws?.path}>
                      {folderName}
                    </span>
                  )}
                  <span className="crumb-sep" aria-hidden>
                    /
                  </span>
                </>
              )}
              <span className="crumb is-current" aria-current="page">
                {title}
              </span>
            </nav>
          )}
        </div>
        {agent && (
          <button type="button" className="icon-btn tasks-toggle" aria-label={K.tasks} title={K.tasks} onClick={() => setTasksOpen(true)}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d="M9 6h11M9 12h11M9 18h11M4 6l1 1 2-2M4 12l1 1 2-2M4 18l1 1 2-2" />
            </svg>
          </button>
        )}
        {tasksOpen && <TasksPanel api={api} onClose={() => setTasksOpen(false)} onApplied={refreshEdits} />}
        {agent && ws && (
          <button
            type="button"
            className={`icon-btn ws-toggle${cardOpen ? " is-on" : ""}`}
            aria-expanded={cardOpen}
            aria-controls="ws-card"
            aria-label={cardOpen ? C.hide : C.show}
            title={cardOpen ? C.hide : C.show}
            onClick={() => setCardOpen((o) => !o)}
          >
            <svg viewBox="0 0 24 24" aria-hidden>
              <rect x="3" y="4" width="18" height="16" rx="2.5" />
              <path d="M15 4v16" />
            </svg>
          </button>
        )}
      </header>

      {agent && (
        <WorkspaceCard ws={ws} edits={edits} busy={busy} onUndo={undo} files={files} onRevert={revert} open={cardOpen} />
      )}

      {/* One composer for both layouts: moving it would remount voice mode and close its microphone. */}
      <div className={active ? "stage" : "hero"}>
        <div className={active ? "stage" : "hero-inner"}>
          {active ? (
            <ChangesContext.Provider value={changes}>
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
                grouped={agent}
              />
              {note && <p className="hint turn-note">{note}</p>}
              {planReady && !busy && (
                <div className="plan-ready" role="status">
                  <span className="hint">{K.planReady}</span>
                  <button type="button" title={K.approveHint} onClick={approvePlan}>
                    {K.approve}
                  </button>
                </div>
              )}
              {route && <p className="hint turn-note">{fmt(route.step ? T.routed : T.chose, { model: nameOf(route.id), why: route.why })}</p>}
              {recalled.length > 0 && (
                <p className="hint turn-note" title={recalled.map((n) => n.text).join("\n\n")}>
                  {fmt(T.recalled, { source: [...new Set(recalled.map((n) => n.title || n.ref))].join(", ") })}
                </p>
              )}
              {errorLine}
            </div>
            </ChangesContext.Provider>
          ) : agent ? (
            <>
              <span className="hero-glyph" aria-hidden>
                <svg viewBox="0 0 24 24">
                  <path d="M8.5 8 4.5 12l4 4M15.5 8l4 4-4 4M13.5 5.5l-3 13" />
                </svg>
              </span>
              <h1 className="hero-title">{folderName ? fmt(C.empty, { folder: folderName }) : C.emptyNoFolder}</h1>
              {ws && (
                <p className="telemetry" title={ws.path}>
                  <span className="telemetry-seg">{ws.path}</span>
                  {ws.branch && (
                    <span className="telemetry-seg">
                      <span className="telemetry-div" aria-hidden>
                        |
                      </span>
                      {ws.branch}
                    </span>
                  )}
                  {canPick && (
                    <button type="button" className="ghost hero-folder" onClick={onPickFolder}>
                      {folder ? C.changeFolder : C.openFolder}
                    </button>
                  )}
                </p>
              )}
            </>
          ) : (
            <>
              <Orb signal={signal} />
              <h1 className="hero-title">{greeting()}</h1>
              {telemetry.length > 0 && (
                <p className="telemetry" aria-label={T.hardwareSummary}>
                  {telemetry.map((seg, i) => (
                    <span key={i} className="telemetry-seg">
                      {i > 0 && (
                        <span className="telemetry-div" aria-hidden>
                          |
                        </span>
                      )}
                      {seg}
                    </span>
                  ))}
                </p>
              )}
            </>
          )}
          <div className={active ? "composer-dock" : "composer-slot"}>
            {composer}
            {active && (
              <Hud
                st={status}
                model={answered ?? current}
                tps={last?.tps ?? 0}
                busy={busy}
                agent={agent}
                agentMode={agentMode}
                context={ctxSize ? (tokens / ctxSize) * 100 : 0}
                onEscalate={lastPrompt && escalate}
                onPrivacy={onPrivacy}
              />
            )}
          </div>
          {!active && (
            <>
              <Suggestions items={tasks ?? (agent ? C.suggestions : T.suggestions)} onPick={seedWith} />
              {errorLine}
            </>
          )}
        </div>
      </div>
    </main>
  );
}
