import { useEffect, useState, type RefObject } from "react";
import type { Api, Conversation, Hardware, Hit, Status } from "../api";
import { BrandMark } from "../Brand";
import type { Mode } from "../Chat";
import { kbd, SHORTCUTS } from "../keys";
import { bareName } from "../models";
import type { Tab } from "../settings/SettingsPanel";
import type { ThemePref } from "../storage";
import { compactGpu } from "../telemetry";
import { groupByDay } from "./groups";
import { useSearch } from "./useSearch";
import { fmt, messages } from "../i18n";
import { folderOf } from "../agent/WorkspaceCard";

const T = messages("sidebar");
const TABS = messages("settings").tabs;
const H = messages("hud");
const F = messages("folder");

/** The settings tabs worth a place in the sidebar, with their icons. */
const NAV: { tab: Tab; icon: string }[] = [
  { tab: "models", icon: "M12 3.5 4 8l8 4.5L20 8l-8-4.5zM4 12.5 12 17l8-4.5M4 16.5 12 21l8-4.5" },
  { tab: "skills", icon: "M12 3.5l2.3 5.2 5.7.6-4.3 3.8 1.2 5.6L12 15.8l-4.9 2.9 1.2-5.6L4 9.3l5.7-.6L12 3.5z" },
  { tab: "tailnet", icon: "M5.5 6.5h13v8h-13zM3.5 18.5h17M9.5 14.5v4M14.5 14.5v4" },
];

type Props = {
  api: Api;
  open: boolean;
  onToggle: () => void;
  conversations: Conversation[];
  current: string | null;
  onOpen: (id: string | null) => void;
  onChanged: () => void;
  onSettings: (tab?: Tab) => void;
  nodeName: string;
  hardware: Hardware | null;
  status: Status | null;
  theme: ThemePref;
  onCycleTheme: () => void;
  mode: Mode;
  onMode: (m: Mode) => void;
  /** Focused by the search shortcut. */
  searchRef: RefObject<HTMLInputElement | null>;
  /** Code mode's recent project folders, most recent first; one starts a new thread there. */
  projects: string[];
  onProject: (path: string) => void;
  onOpenFolder: () => void;
};

export function Sidebar({
  api,
  open,
  onToggle,
  conversations,
  current,
  onOpen,
  onChanged,
  onSettings,
  nodeName,
  hardware,
  status,
  theme,
  onCycleTheme,
  mode,
  onMode,
  searchRef,
  projects,
  onProject,
  onOpenFolder,
}: Props) {
  const [q, setQ] = useState("");
  const hits = useSearch(api, q);
  const [editing, setEditing] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  useEffect(() => setConfirming(null), [conversations]);

  // Each mode keeps its own history; a search hit whose conversation isn't listed yet stays in.
  const agent = mode === "code";
  const byId = new Map(conversations.map((c) => [c.id, c]));
  const mine = conversations.filter((c) => c.agent === agent);
  const searching = hits !== null;
  const found = searching ? hits.filter((h) => (byId.get(h.id)?.agent ?? agent) === agent) : [];
  const groups = searching ? [] : groupByDay(mine, new Date());

  async function rename(id: string, title: string) {
    setEditing(null);
    if (title.trim()) await api.update(id, { title: title.trim() });
    onChanged();
  }

  async function remove(id: string) {
    if (confirming !== id) return setConfirming(id);
    await api.remove(id);
    if (id === current) onOpen(null);
    onChanged();
  }

  function renderItem(c: Hit) {
    return (
      <li key={c.id} className={c.id === current ? "is-current" : undefined}>
        {editing === c.id ? (
          <form onSubmit={(e) => (e.preventDefault(), rename(c.id, new FormData(e.currentTarget).get("title") as string))}>
            <input
              name="title"
              className="conv-rename"
              aria-label={T.newTitle}
              defaultValue={c.title}
              autoFocus
              onBlur={(e) => rename(c.id, e.currentTarget.value)}
              onKeyDown={(e) => e.key === "Escape" && setEditing(null)}
            />
          </form>
        ) : (
          <button className="conv" onClick={() => onOpen(c.id)} aria-current={c.id === current ? "page" : undefined}>
            <span className="conv-title">{c.title || T.untitled}</span>
            {c.snippet && <span className="conv-snippet">{c.snippet}</span>}
          </button>
        )}
        <span className="conv-actions">
          <button aria-label={fmt(T.rename, { title: c.title })} onClick={() => setEditing(c.id)}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d="M4 20h4L19 9l-4-4L4 16v4zM14 6l4 4" />
            </svg>
          </button>
          <button
            className={confirming === c.id ? "is-confirming" : undefined}
            aria-label={confirming === c.id ? fmt(T.confirmDelete, { title: c.title }) : fmt(T.delete, { title: c.title })}
            onClick={() => remove(c.id)}
          >
            {confirming === c.id ? (
              T.deleteQ
            ) : (
              <svg viewBox="0 0 24 24" aria-hidden>
                <path d="M5 7h14M10 7V5h4v2M7 7l1 12h8l1-12" />
              </svg>
            )}
          </button>
        </span>
      </li>
    );
  }

  const gpu = hardware?.gpus[0];
  const machine = hardware ? (gpu ? compactGpu(gpu.name) : T.backend[hardware.backend]) : null;
  const inMemory = status?.loaded[0];
  const peers = status?.peers ?? 0;

  return (
    <aside className="sidebar" aria-label={T.chats} inert={!open}>
      <div className="sidebar-head">
        <button type="button" className="brand-home" onClick={() => onOpen(null)}>
          <BrandMark size={22} />
          <span className="wordmark">lair</span>
        </button>
        <button type="button" className="icon-btn" aria-label={T.close} title={`${T.close} (${kbd(SHORTCUTS.sidebar)})`} onClick={onToggle}>
          <svg viewBox="0 0 24 24" aria-hidden>
            <rect x="3" y="4" width="18" height="16" rx="2.5" />
            <path d="M9 4v16" />
          </svg>
        </button>
      </div>

      <div className="mode-switch" role="radiogroup" aria-label={T.mode} data-mode={mode}>
        {(["chat", "code"] as const).map((m) => (
          <button
            key={m}
            type="button"
            role="radio"
            aria-checked={mode === m}
            title={`${m === "chat" ? T.chatHint : T.codeHint} (${kbd(SHORTCUTS[m])})`}
            onClick={() => onMode(m)}
          >
            {m === "chat" ? T.chat : T.code}
          </button>
        ))}
      </div>

      <button type="button" className="sidebar-new" title={kbd(SHORTCUTS.newChat)} onClick={() => onOpen(null)}>
        <svg viewBox="0 0 24 24" aria-hidden>
          <path d="M12 5v14M5 12h14" />
        </svg>
        <span>{agent ? T.newThread : T.newChat}</span>
      </button>

      <label className="sidebar-search-wrap">
        <svg viewBox="0 0 24 24" aria-hidden>
          <circle cx="11" cy="11" r="6.5" />
          <path d="M16 16l4.5 4.5" />
        </svg>
        <input
          ref={searchRef}
          className="sidebar-search"
          type="search"
          placeholder={T.search}
          aria-label={T.search}
          aria-keyshortcuts={kbd(SHORTCUTS.search).replace("⌘", "Meta+")}
          value={q}
          onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => e.key === "Escape" && (setQ(""), e.currentTarget.blur())}
        />
        {!q && <kbd className="kbd">{kbd(SHORTCUTS.search)}</kbd>}
      </label>

      <nav className="sidebar-nav" aria-label={T.places}>
        {NAV.map(({ tab, icon }) => (
          <button key={tab} type="button" className="nav-item" onClick={() => onSettings(tab)}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d={icon} />
            </svg>
            <span>{TABS[tab]}</span>
          </button>
        ))}
      </nav>

      <div className="conv-scroll">
        {agent && !searching && (
          <section aria-label={F.projects}>
            <p className="conv-group conv-group-row">
              {F.projects}
              <button type="button" className="icon-btn" aria-label={F.title} title={F.title} onClick={onOpenFolder}>
                <svg viewBox="0 0 24 24" aria-hidden>
                  <path d="M12 8v8M8 12h8" />
                </svg>
              </button>
            </p>
            <ul className="conv-list">
              {projects.map((p) => (
                <li key={p}>
                  <button className="conv" title={p} onClick={() => onProject(p)}>
                    <span className="conv-title">{folderOf(p)}</span>
                    <span className="conv-snippet">{p}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
        {searching ? (
          found.length > 0 && (
            <>
              <p className="conv-group">{T.results}</p>
              <ul className="conv-list">{found.map(renderItem)}</ul>
            </>
          )
        ) : (
          groups.map(([bucket, cs]) => (
            <section key={bucket} aria-label={T.groups[bucket]}>
              <p className="conv-group">{T.groups[bucket]}</p>
              <ul className="conv-list">{cs.map((c) => renderItem({ id: c.id, title: c.title, snippet: "" }))}</ul>
            </section>
          ))
        )}
        {(searching ? found.length === 0 : groups.length === 0) && (
          <p className="sidebar-empty">{q ? fmt(T.none, { query: q }) : agent ? T.emptyCode : T.empty}</p>
        )}
      </div>

      <footer className="node-card">
        <button type="button" className="node-main" title={T.nodeHint} onClick={() => onSettings("models")}>
          <span className="node-line">
            <span className={`led${status ? " is-ok" : ""}`} aria-hidden />
            <span className="node-name">{status?.node ?? nodeName}</span>
            {peers > 0 && <span className="node-peers">{fmt(H.peers, { n: peers })}</span>}
          </span>
          <span className="node-detail">
            {inMemory ? fmt(T.inMemory, { model: bareName(inMemory.id) }) : machine ? machine : T.noModel}
          </span>
        </button>
        <div className="node-actions">
          <button type="button" className="icon-btn" aria-label={T.settings} title={T.settings} onClick={() => onSettings()}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <circle cx="12" cy="12" r="3.2" />
              <path d="M19.4 15a1.6 1.6 0 0 0 .3 1.8l.1.1a2 2 0 0 1-2.8 2.8l-.1-.1a1.6 1.6 0 0 0-1.8-.3 1.6 1.6 0 0 0-1 1.5V21a2 2 0 0 1-4 0v-.1a1.6 1.6 0 0 0-1-1.5 1.6 1.6 0 0 0-1.8.3l-.1.1a2 2 0 0 1-2.8-2.8l.1-.1a1.6 1.6 0 0 0 .3-1.8 1.6 1.6 0 0 0-1.5-1H3a2 2 0 0 1 0-4h.1a1.6 1.6 0 0 0 1.5-1 1.6 1.6 0 0 0-.3-1.8l-.1-.1a2 2 0 0 1 2.8-2.8l.1.1a1.6 1.6 0 0 0 1.8.3h.1a1.6 1.6 0 0 0 1-1.5V3a2 2 0 0 1 4 0v.1a1.6 1.6 0 0 0 1 1.5 1.6 1.6 0 0 0 1.8-.3l.1-.1a2 2 0 0 1 2.8 2.8l-.1.1a1.6 1.6 0 0 0-.3 1.8v.1a1.6 1.6 0 0 0 1.5 1H21a2 2 0 0 1 0 4h-.1a1.6 1.6 0 0 0-1.5 1z" />
            </svg>
          </button>
          <button type="button" className="icon-btn" aria-label={T.theme[theme]} title={T.theme[theme]} onClick={onCycleTheme}>
            {theme === "light" ? (
              <svg viewBox="0 0 24 24" aria-hidden>
                <circle cx="12" cy="12" r="4" />
                <path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" />
              </svg>
            ) : theme === "dark" ? (
              <svg viewBox="0 0 24 24" aria-hidden>
                <path d="M20 14.5A8 8 0 1 1 9.5 4a6.4 6.4 0 0 0 10.5 10.5Z" />
              </svg>
            ) : (
              <svg viewBox="0 0 24 24" aria-hidden>
                <circle cx="12" cy="12" r="8" />
                <path d="M12 4v16" />
                <path d="M12 4a8 8 0 0 1 0 16" fill="currentColor" stroke="none" opacity="0.35" />
              </svg>
            )}
          </button>
        </div>
      </footer>
    </aside>
  );
}
