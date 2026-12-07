import { useEffect, useState } from "react";
import type { Api, Conversation, Hardware, Hit } from "../api";
import { BrandMark } from "../Brand";
import type { ThemePref } from "../storage";
import { useSearch } from "./useSearch";
import { pick } from "../i18n";

const T = pick({
  en: {
    rename: (n: string) => `Rename ${n}`,
    close: "Collapse sidebar",
    chats: "Chats",
    newChat: "New chat",
    search: "Search chats",
    older: "Older",
    newTitle: "New title",
    untitled: "Untitled",
    confirmDelete: (t: string) => `Confirm deleting ${t}`,
    delete: (t: string) => `Delete ${t}`,
    deleteQ: "Delete?",
    none: (q: string) => `Nothing found for “${q}”.`,
    empty: "Your local chats show up here.",
    settings: "Settings",
    nodeHint: "Hardware & models on this machine",
    theme: { system: "Theme: System (switch to Dark)", dark: "Theme: Dark (switch to Light)", light: "Theme: Light (switch to System)" },
    backend: { cuda: "CUDA", vulkan: "Vulkan", metal: "Metal", cpu: "CPU" },
  },
  pt: {
    rename: (n: string) => `Renomear ${n}`,
    close: "Recolher barra lateral",
    chats: "Conversas",
    newChat: "Nova conversa",
    search: "Buscar conversas",
    older: "Anteriores",
    newTitle: "Novo título",
    untitled: "Sem título",
    confirmDelete: (t: string) => `Confirmar exclusão de ${t}`,
    delete: (t: string) => `Excluir ${t}`,
    deleteQ: "Excluir?",
    none: (q: string) => `Nada encontrado para “${q}”.`,
    empty: "Suas conversas locais aparecem aqui.",
    settings: "Configurações",
    nodeHint: "Hardware e modelos desta máquina",
    theme: { system: "Tema: Sistema (mudar para Escuro)", dark: "Tema: Escuro (mudar para Claro)", light: "Tema: Claro (mudar para Sistema)" },
    backend: { cuda: "CUDA", vulkan: "Vulkan", metal: "Metal", cpu: "CPU" },
  },
});

const SEVEN_DAYS_SEC = 7 * 24 * 60 * 60;

type Props = {
  api: Api;
  open: boolean;
  onToggle: () => void;
  conversations: Conversation[];
  current: string | null;
  onOpen: (id: string | null) => void;
  onChanged: () => void;
  onSettings: () => void;
  onModels: () => void;
  nodeName: string;
  hardware: Hardware | null;
  theme: ThemePref;
  onCycleTheme: () => void;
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
  onModels,
  nodeName,
  hardware,
  theme,
  onCycleTheme,
}: Props) {
  const [q, setQ] = useState("");
  const hits = useSearch(api, q);
  const [editing, setEditing] = useState<string | null>(null);
  const [confirming, setConfirming] = useState<string | null>(null);
  useEffect(() => setConfirming(null), [conversations]);

  const searching = hits !== null;
  const nowSec = Math.floor(Date.now() / 1000);
  const recent: Hit[] = searching
    ? hits
    : conversations
        .filter((c) => !c.updated || nowSec - c.updated <= SEVEN_DAYS_SEC)
        .map((c) => ({ id: c.id, title: c.title, snippet: "" }));
  const older: Hit[] = searching
    ? []
    : conversations
        .filter((c) => c.updated > 0 && nowSec - c.updated > SEVEN_DAYS_SEC)
        .map((c) => ({ id: c.id, title: c.title, snippet: "" }));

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
          <button aria-label={T.rename(c.title)} onClick={() => setEditing(c.id)}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d="M4 20h4L19 9l-4-4L4 16v4zM14 6l4 4" />
            </svg>
          </button>
          <button
            className={confirming === c.id ? "is-confirming" : undefined}
            aria-label={confirming === c.id ? T.confirmDelete(c.title) : T.delete(c.title)}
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

  const backend = hardware ? T.backend[hardware.backend] : null;
  const hasAny = recent.length > 0 || older.length > 0;

  return (
    <aside className="sidebar" aria-label={T.chats} inert={!open}>
      <div className="sidebar-head">
        <button type="button" className="brand-home" onClick={() => onOpen(null)}>
          <BrandMark size={26} />
          <span className="wordmark">lair</span>
        </button>
        <button type="button" className="icon-btn" aria-label={T.close} title={T.close} onClick={onToggle}>
          <svg viewBox="0 0 24 24" aria-hidden>
            <rect x="3" y="4" width="18" height="16" rx="2.5" />
            <path d="M9 4v16" />
          </svg>
        </button>
      </div>

      <button type="button" className="sidebar-new" onClick={() => onOpen(null)}>
        <svg viewBox="0 0 24 24" aria-hidden>
          <path d="M12 5v14M5 12h14" />
        </svg>
        <span>{T.newChat}</span>
      </button>

      <label className="sidebar-search-wrap">
        <svg viewBox="0 0 24 24" aria-hidden>
          <circle cx="11" cy="11" r="6.5" />
          <path d="M16 16l4.5 4.5" />
        </svg>
        <input
          className="sidebar-search"
          type="search"
          placeholder={T.search}
          aria-label={T.search}
          value={q}
          onChange={(e) => setQ(e.target.value)}
        />
      </label>

      <div className="conv-scroll">
        {recent.length > 0 && <ul className="conv-list">{recent.map(renderItem)}</ul>}
        {older.length > 0 && (
          <>
            <p className="conv-group">{T.older}</p>
            <ul className="conv-list">{older.map(renderItem)}</ul>
          </>
        )}
        {!hasAny && <p className="sidebar-empty">{q ? T.none(q) : T.empty}</p>}
      </div>

      <footer className="sidebar-foot">
        <button type="button" className="node-strip" title={T.nodeHint} onClick={onModels}>
          <span className="led is-ok" aria-hidden />
          <span className="node-strip-label">
            {nodeName}
            {backend ? ` · ${backend}` : ""}
          </span>
        </button>
        <div className="sidebar-foot-row">
          <button type="button" className="sidebar-settings" onClick={onSettings}>
            <span>{T.settings}</span>
            <svg viewBox="0 0 24 24" aria-hidden>
              <circle cx="12" cy="12" r="3.2" />
              <path d="M19.4 15a1.6 1.6 0 0 0 .3 1.8l.1.1a2 2 0 0 1-2.8 2.8l-.1-.1a1.6 1.6 0 0 0-1.8-.3 1.6 1.6 0 0 0-1 1.5V21a2 2 0 0 1-4 0v-.1a1.6 1.6 0 0 0-1-1.5 1.6 1.6 0 0 0-1.8.3l-.1.1a2 2 0 0 1-2.8-2.8l.1-.1a1.6 1.6 0 0 0 .3-1.8 1.6 1.6 0 0 0-1.5-1H3a2 2 0 0 1 0-4h.1a1.6 1.6 0 0 0 1.5-1 1.6 1.6 0 0 0-.3-1.8l-.1-.1a2 2 0 0 1 2.8-2.8l.1.1a1.6 1.6 0 0 0 1.8.3h.1a1.6 1.6 0 0 0 1-1.5V3a2 2 0 0 1 4 0v.1a1.6 1.6 0 0 0 1 1.5 1.6 1.6 0 0 0 1.8-.3l.1-.1a2 2 0 0 1 2.8 2.8l-.1.1a1.6 1.6 0 0 0-.3 1.8v.1a1.6 1.6 0 0 0 1.5 1H21a2 2 0 0 1 0 4h-.1a1.6 1.6 0 0 0-1.5 1z" />
            </svg>
          </button>
          <button
            type="button"
            className="icon-btn theme-btn"
            aria-label={T.theme[theme]}
            title={T.theme[theme]}
            onClick={onCycleTheme}
          >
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
