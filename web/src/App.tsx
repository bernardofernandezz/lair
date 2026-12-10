import { useCallback, useEffect, useRef, useState } from "react";
import {
  AuthError,
  client,
  convPath,
  type Api,
  type Conversation,
  type Effort,
  type FileTypes,
  type Hardware,
  type ModelInfo,
} from "./api";
import { BrandMark } from "./Brand";
import { Chat, type Mode } from "./Chat";
import { Sidebar } from "./conversations/Sidebar";
import { SettingsPanel, type Tab } from "./settings/SettingsPanel";
import { Gate } from "./Gate";
import { newSignal, type OrbSignal } from "./Orb";
import { watchFavicon } from "./favicon";
import { useStatus } from "./Hud";
import { pressed, SHORTCUTS } from "./keys";
import { applyTheme, load, loadTheme, save, type ThemePref } from "./storage";
import { messages, useLocale } from "./i18n";
import { FolderPicker, recentFolders } from "./agent/FolderPicker";

const T = messages("app");

type Phase =
  | { kind: "connecting" }
  | { kind: "gate"; error?: string; attempt: number }
  | { kind: "offline" }
  | {
      kind: "ready";
      api: Api;
      models: ModelInfo[];
      fileTypes: FileTypes;
      defaultEffort: Effort;
      nodeName: string;
      peerCount: number;
      hardware: Hardware | null;
    };

const idFromPath = () => /^\/c\/([^/]+)/.exec(location.pathname)?.[1] ?? null;

/** `lair app <path>` opens the UI on `/?folder=<path>`: Code mode on that folder. Read once at startup. */
const launched = new URLSearchParams(location.search).get("folder");

const NEXT_THEME: Record<ThemePref, ThemePref> = { system: "dark", dark: "light", light: "system" };

export function App() {
  const signal = useRef<OrbSignal>(newSignal());
  const [phase, setPhase] = useState<Phase>({ kind: "connecting" });
  const [theme, setTheme] = useState<ThemePref>(loadTheme);
  // Every string reads the current language at render, so a switch only needs this re-render.
  useLocale();

  useEffect(() => watchFavicon(() => signal.current), []);

  const cycleTheme = useCallback(() => {
    setTheme((prev) => {
      const next = NEXT_THEME[prev];
      save("theme", next === "system" ? "" : next);
      applyTheme(next);
      return next;
    });
  }, []);

  const connect = useCallback(async (token: string) => {
    const api = client(token);
    try {
      const [models, fileTypes, settings, hardware] = await Promise.all([
        api.models(),
        api.fileTypes(),
        api.settings(),
        api.hardware().catch(() => null),
      ]);
      save("token", token);
      await api.session().catch(() => {});
      setPhase({
        kind: "ready",
        api,
        models,
        fileTypes,
        defaultEffort: settings.system.reasoning,
        nodeName: settings.system.name || settings.system.autoName || "local",
        peerCount: settings.discovered.length,
        hardware,
      });
    } catch (e) {
      if (!(e instanceof AuthError)) return setPhase({ kind: "offline" });
      save("token", "");
      setPhase((p) => ({
        kind: "gate",
        error: token ? e.message : undefined,
        attempt: p.kind === "gate" ? p.attempt + 1 : 0,
      }));
    }
  }, []);

  useEffect(() => {
    connect(load("token"));
  }, [connect]);

  const authLost = useCallback(() => {
    save("token", "");
    setPhase({ kind: "gate", error: T.expired, attempt: 0 });
  }, []);

  return (
    <>
      {phase.kind === "gate" && <Gate error={phase.error} attempt={phase.attempt} onSubmit={connect} />}
      {phase.kind === "offline" && (
        <div className="standalone">
          <div className="gate-card" role="alert">
            <div className="standalone-brand">
              <BrandMark size={30} />
              <span className="wordmark">lair</span>
            </div>
            <p className="gate-title">{T.offline}</p>
            <p className="gate-sub">
              {T.offlineHint1}
              <code>lair serve</code>
              {T.offlineHint2}
            </p>
            <button className="solid" onClick={() => connect(load("token"))}>
              {T.retry}
            </button>
          </div>
        </div>
      )}
      {phase.kind === "ready" && (
        <Workspace
          api={phase.api}
          models={phase.models}
          fileTypes={phase.fileTypes}
          defaultEffort={phase.defaultEffort}
          nodeName={phase.nodeName}
          peerCount={phase.peerCount}
          hardware={phase.hardware}
          signal={signal}
          theme={theme}
          onCycleTheme={cycleTheme}
          onAuthLost={authLost}
        />
      )}
    </>
  );
}

type WorkspaceProps = {
  api: Api;
  models: ModelInfo[];
  fileTypes: FileTypes;
  defaultEffort: Effort;
  nodeName: string;
  peerCount: number;
  hardware: Hardware | null;
  signal: React.RefObject<OrbSignal>;
  theme: ThemePref;
  onCycleTheme: () => void;
  onAuthLost: () => void;
};

/** The signed-in shell: the sidebar on the window's frame, the conversation in an inset panel beside it. */
function Workspace({
  api,
  models,
  fileTypes,
  defaultEffort,
  nodeName,
  peerCount,
  hardware,
  signal,
  theme,
  onCycleTheme,
  onAuthLost,
}: WorkspaceProps) {
  const [current, setCurrent] = useState(idFromPath);
  // Remounts the chat on navigation only; creating a conversation mid-turn must not cut the stream.
  const [visit, setVisit] = useState(0);
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const [open, setOpen] = useState(() => innerWidth > 900 && load("sidebar") !== "closed");
  const [mode, setMode] = useState<Mode>(() => (launched || load("mode") === "code" ? "code" : "chat"));
  const [folder, setFolder] = useState<string | null>(() => launched || load("folder") || null);
  const [picking, setPicking] = useState(false);
  const status = useStatus(api);
  const search = useRef<HTMLInputElement>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsTab, setSettingsTab] = useState<Tab | undefined>();
  // Bumped when a model download finishes, so the chat lists it.
  const [modelsKey, setModelsKey] = useState(0);
  const openSettings = (tab?: Tab) => {
    setSettingsTab(tab);
    setSettingsOpen(true);
  };

  const refresh = useCallback(() => {
    api.conversations().then(setConversations, (e) => e instanceof AuthError && onAuthLost());
  }, [api, onAuthLost]);

  useEffect(refresh, [refresh]);
  useEffect(() => save("sidebar", open ? "open" : "closed"), [open]);
  useEffect(() => save("mode", mode), [mode]);
  useEffect(() => save("folder", folder ?? ""), [folder]);
  useEffect(() => {
    if (launched) history.replaceState(null, "", location.pathname);
  }, []);
  useEffect(() => {
    if (location.hash === "#config") setSettingsOpen(true);
  }, []);
  useEffect(() => {
    const onPop = () => {
      setCurrent(idFromPath());
      setVisit((v) => v + 1);
    };
    addEventListener("popstate", onPop);
    return () => removeEventListener("popstate", onPop);
  }, []);

  const go = useCallback((id: string | null) => {
    history.pushState(null, "", id ? convPath(id) : "/");
    setCurrent(id);
    setVisit((v) => v + 1);
    if (innerWidth <= 900) setOpen(false);
  }, []);

  /** Each mode starts on its own new conversation. */
  const switchMode = useCallback(
    (m: Mode) => {
      setMode(m);
      go(null);
    },
    [go],
  );

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // The settings dialog has its own keys; the shell's wait behind it.
      if (e.defaultPrevented || document.querySelector("dialog[open]")) return;
      const actions: [typeof SHORTCUTS[keyof typeof SHORTCUTS], () => void][] = [
        [SHORTCUTS.newChat, () => go(null)],
        [SHORTCUTS.sidebar, () => setOpen((o) => !o)],
        [SHORTCUTS.chat, () => switchMode("chat")],
        [SHORTCUTS.code, () => switchMode("code")],
        [
          SHORTCUTS.search,
          () => {
            setOpen(true);
            // The sidebar is inert until it opens, so focus waits a frame.
            requestAnimationFrame(() => search.current?.focus());
          },
        ],
      ];
      const hit = actions.find(([s]) => pressed(e, s));
      if (!hit) return;
      e.preventDefault();
      hit[1]();
    };
    addEventListener("keydown", onKey);
    return () => removeEventListener("keydown", onKey);
  }, [go, switchMode]);

  /** A new Code conversation in `path`. */
  const openFolder = useCallback(
    (path: string) => {
      setPicking(false);
      setFolder(path);
      setMode("code");
      go(null);
    },
    [go],
  );
  const recent = recentFolders(conversations, folder);

  const activeTitle = current ? conversations.find((c) => c.id === current)?.title || null : null;

  return (
    <div className={`workspace${open ? " has-sidebar" : ""}`}>
      {open && <div className="sidebar-scrim" aria-hidden onClick={() => setOpen(false)} />}
      <Sidebar
        api={api}
        open={open}
        onToggle={() => setOpen((o) => !o)}
        conversations={conversations}
        current={current}
        onOpen={go}
        onChanged={refresh}
        onSettings={openSettings}
        nodeName={nodeName}
        hardware={hardware}
        status={status}
        theme={theme}
        onCycleTheme={onCycleTheme}
        mode={mode}
        onMode={switchMode}
        searchRef={search}
        projects={recent}
        onProject={openFolder}
        onOpenFolder={() => setPicking(true)}
      />
      {picking && <FolderPicker api={api} recent={recent} onPick={openFolder} onClose={() => setPicking(false)} />}
      <SettingsPanel
        api={api}
        open={settingsOpen}
        tab={settingsTab}
        onClose={() => setSettingsOpen(false)}
        onModelsChanged={() => setModelsKey((k) => k + 1)}
      />
      <Chat
        key={visit}
        api={api}
        models={models}
        fileTypes={fileTypes}
        defaultEffort={defaultEffort}
        hardware={hardware}
        peerCount={peerCount}
        mode={mode}
        onMode={setMode}
        status={status}
        sidebarOpen={open}
        onToggleSidebar={() => setOpen((o) => !o)}
        chatTitle={activeTitle}
        onOpen={go}
        conversationId={current}
        conversations={conversations}
        signal={signal}
        onCreated={(id) => {
          history.replaceState(null, "", convPath(id));
          setCurrent(id);
          refresh();
        }}
        onTurnEnd={refresh}
        onNew={() => go(null)}
        onAuthLost={onAuthLost}
        onPrivacy={() => openSettings("privacy")}
        modelsKey={modelsKey}
        onMoreModels={() => openSettings("models")}
        folder={folder}
        onPickFolder={() => setPicking(true)}
        onFolderGone={() => setFolder(null)}
      />
    </div>
  );
}
