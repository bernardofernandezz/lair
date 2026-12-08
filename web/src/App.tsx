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
import { Chat } from "./Chat";
import { Sidebar } from "./conversations/Sidebar";
import { SettingsPanel, type Tab } from "./settings/SettingsPanel";
import { Gate } from "./Gate";
import { newSignal, type OrbSignal } from "./Orb";
import { watchFavicon } from "./favicon";
import { applyTheme, load, loadTheme, save, type ThemePref } from "./storage";
import { pick } from "./i18n";

const T = pick({
  en: {
    offline: "lair server isn't responding",
    offlineHint1: "Check that ",
    offlineHint2: " is running on this machine and try again.",
    retry: "Reconnect",
    expired: "The token stopped working. Sign in again.",
  },
  pt: {
    offline: "O servidor lair não respondeu",
    offlineHint1: "Confira se o ",
    offlineHint2: " está rodando nesta máquina e tente de novo.",
    retry: "Reconectar",
    expired: "O token deixou de valer. Entre de novo.",
  },
});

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

const NEXT_THEME: Record<ThemePref, ThemePref> = { system: "dark", dark: "light", light: "system" };

export function App() {
  const signal = useRef<OrbSignal>(newSignal());
  const [phase, setPhase] = useState<Phase>({ kind: "connecting" });
  const [theme, setTheme] = useState<ThemePref>(loadTheme);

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

/** The signed-in shell: recessed matte sidebar rail on the left, main instrument workspace on the right. */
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
  const [open, setOpen] = useState(() => (load("sidebar") || (innerWidth > 900 ? "open" : "closed")) === "open");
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
        onSettings={() => openSettings()}
        onModels={() => openSettings("models")}
        nodeName={nodeName}
        hardware={hardware}
        theme={theme}
        onCycleTheme={onCycleTheme}
      />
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
      />
    </div>
  );
}
