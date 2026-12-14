import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Api, Conversation, FileTypes, Ref, SlashCommand } from "./api";
import { mentionAt, slashQuery, useMentionOptions } from "./conversations/mention";
import { fmt, messages } from "./i18n";
import { num } from "./models";

const T = messages("composer");
const K = messages("tasks");

const MAX_FILES = 8;

/** A file picked for the next message; `image` ones go to the model as pixels. */
export type Pending = { file: File; image: boolean };

const extOf = (name: string) => name.slice(name.lastIndexOf(".") + 1).toLowerCase();

type Props = {
  api: Api;
  conversations: Conversation[];
  /** Conversation being written in, which cannot cite itself. */
  current: string | null;
  busy: boolean;
  /** Text put in from outside: a starter prompt replaces the draft, a dictated one (`append`) follows it. */
  seed?: { text: string; nonce: number; append?: boolean } | null;
  /** Context meter, model chip: shown in the tools row before send. */
  tools: ReactNode;
  /** What the empty field says; the mode's own hint. */
  placeholder?: string;
  /** The chosen model sees images; otherwise they are refused here with the reason. */
  vision: boolean;
  fileTypes: FileTypes;
  onSend: (text: string, refs: Ref[], files: Pending[]) => void;
  onStop: () => void;
  /** Every keystroke, so the basalt core can listen. */
  onType?: () => void;
  /** Runs the draft as a background task instead of sending it, answering whether it started; Code mode only. */
  onBackground?: (text: string) => Promise<boolean>;
};

export function Composer({ api, conversations, current, busy, seed, tools, placeholder, vision, fileTypes: types, onSend, onStop, onType, onBackground }: Props) {
  const [draft, setDraft] = useState("");
  const [refs, setRefs] = useState<Ref[]>([]);
  const [files, setFiles] = useState<Pending[]>([]);
  const [warn, setWarn] = useState<string | null>(null);
  const [mention, setMention] = useState<{ start: number; query: string } | null>(null);
  const [hi, setHi] = useState(0);
  const [dragging, setDragging] = useState(false);
  const [starting, setStarting] = useState(false);
  const input = useRef<HTMLTextAreaElement>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const exclude = [...refs.map((r) => r.id), ...(current ? [current] : [])];
  const options = useMentionOptions(api, conversations, mention?.query ?? null, exclude);
  const [commands, setCommands] = useState<SlashCommand[]>([]);
  const [slashOff, setSlashOff] = useState(false);
  useEffect(() => {
    api.commands().then(setCommands, () => setCommands([]));
  }, [api]);
  const slash = slashQuery(draft);
  const commandOptions = slash === null ? [] : commands.filter((c) => c.name.startsWith(slash.toLowerCase())).slice(0, 8);

  const previews = useMemo(() => new Map(files.filter((f) => f.image).map((f) => [f, URL.createObjectURL(f.file)])), [files]);
  useEffect(() => () => previews.forEach((u) => URL.revokeObjectURL(u)), [previews]);
  useEffect(() => {
    if (vision || !files.some((f) => f.image)) return;
    setFiles((fs) => fs.filter((f) => !f.image));
    setWarn(T.imagesDropped);
  }, [vision, files]);

  useEffect(() => {
    if (!seed) return;
    const text = seed.append && draft.trim() ? `${draft.trimEnd()} ${seed.text}` : seed.text;
    setDraft(text);
    const el = input.current;
    if (el) {
      el.focus();
      el.setSelectionRange(text.length, text.length);
    }
    const m = mentionAt(text, text.length);
    setMention(m);
  }, [seed]);

  function track(text: string, caret: number) {
    setDraft(text);
    onType?.();
    const m = mentionAt(text, caret);
    if (m?.query !== mention?.query || slashQuery(text) !== slash) setHi(0);
    if (text !== draft) setSlashOff(false);
    setMention(m);
  }

  /** Enter on a command already typed in full sends it; otherwise it fills in the name. */
  function pickCommand(c: SlashCommand, enter: boolean) {
    if (enter && draft === `/${c.name}`) return submit();
    setDraft(`/${c.name} `);
    input.current?.focus();
  }

  function pickRef(r: Ref) {
    if (!mention) return;
    const end = mention.start + 1 + mention.query.length;
    setDraft(draft.slice(0, mention.start) + draft.slice(end).replace(/^ /, ""));
    setRefs([...refs, r]);
    setMention(null);
    input.current?.focus();
  }

  function addFiles(picked: File[]) {
    if (!picked.length) return;
    setWarn(null);
    const image = (f: File) => types.images.includes(extOf(f.name));
    const accepted = (f: File) => (image(f) ? vision : types.documents.includes(extOf(f.name)));
    const good = picked.filter(accepted);
    const bad = picked.filter((f) => !good.includes(f));
    const take = good.slice(0, Math.max(0, MAX_FILES - files.length));
    if (take.length) setFiles([...files, ...take.map((file) => ({ file, image: image(file) }))]);
    if (bad.some(image)) setWarn(T.noVision);
    else if (bad.length) setWarn(T.accepted);
    else if (good.length > take.length) setWarn(fmt(T.tooMany, { n: MAX_FILES }));
  }

  const remove = (f: Pending) => setFiles(files.filter((x) => x !== f));
  const kB = (n: number) => (n < 1024 ? `${n} B` : n < 1024 * 1024 ? `${Math.round(n / 1024)} kB` : `${num(n / (1024 * 1024), 1)} MB`);

  function submit() {
    const text = draft.trim();
    if ((!text && files.length === 0) || busy) return;
    onSend(text, refs, files);
    setDraft("");
    setRefs([]);
    setFiles([]);
    setMention(null);
  }

  async function runInBackground() {
    const text = draft.trim();
    if (!onBackground) return;
    setStarting(true);
    const started = await onBackground(text);
    setStarting(false);
    // What was typed since stays.
    if (started) setDraft((d) => (d.trim() === text ? "" : d));
  }

  const picking = mention !== null && options.length > 0;
  const slashing = !picking && !slashOff && commandOptions.length > 0;
  const canSend = !busy && (draft.trim() !== "" || files.length > 0);

  return (
    <form
      className={`composer${dragging ? " is-dropping" : ""}`}
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
      onDragOver={(e) => {
        if (busy || !e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node)) setDragging(false);
      }}
      onDrop={(e) => {
        if (!e.dataTransfer.files.length) return;
        e.preventDefault();
        setDragging(false);
        addFiles(Array.from(e.dataTransfer.files));
      }}
      onPaste={(e) => {
        const pasted = Array.from(e.clipboardData.files);
        if (!pasted.length) return;
        e.preventDefault();
        addFiles(pasted);
      }}
    >
      {dragging && (
        <div className="drop-hint" aria-hidden>
          {T.drop}
        </div>
      )}
      {warn && (
        <p className="composer-warn" role="status">
          {warn}
        </p>
      )}
      {picking && (
        <ul className="mention" role="listbox" aria-label={T.cite}>
          {options.map((o, i) => (
            <li
              key={o.id}
              role="option"
              aria-selected={i === hi}
              className={i === hi ? "is-hi" : undefined}
              onPointerEnter={() => setHi(i)}
              onPointerDown={(e) => (e.preventDefault(), pickRef(o))}
            >
              {o.title}
            </li>
          ))}
        </ul>
      )}
      {slashing && (
        <ul className="mention" role="listbox" aria-label={T.commands}>
          {commandOptions.map((c, i) => (
            <li
              key={c.name}
              role="option"
              aria-selected={i === hi}
              className={i === hi ? "is-hi" : undefined}
              onPointerEnter={() => setHi(i)}
              onPointerDown={(e) => (e.preventDefault(), pickCommand(c, false))}
            >
              /{c.name}
              {c.argumentHint && <span className="cmd-hint"> {c.argumentHint}</span>}
              {c.description && <span className="cmd-desc">{c.description}</span>}
            </li>
          ))}
        </ul>
      )}
      {(refs.length > 0 || files.length > 0) && (
        <span className="ref-chips">
          {refs.map((r) => (
            <span key={r.id} className="ref-chip">
              <span>{r.title}</span>
              <button type="button" aria-label={fmt(T.remove, { name: r.title })} onClick={() => setRefs(refs.filter((x) => x.id !== r.id))}>
                ×
              </button>
            </span>
          ))}
          {files.map((f, i) => (
            <span key={`${i}-${f.file.name}`} className={`ref-chip is-file${previews.has(f) ? " is-image" : ""}`}>
              {previews.has(f) ? (
                <img src={previews.get(f)} alt="" />
              ) : (
                <svg viewBox="0 0 24 24" aria-hidden>
                  <path d="M7 5h7l5 5v9a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1zM13 5v6h6" />
                </svg>
              )}
              <span>
                {f.file.name} <em>{kB(f.file.size)}</em>
              </span>
              <button type="button" aria-label={fmt(T.remove, { name: f.file.name })} onClick={() => remove(f)}>
                ×
              </button>
            </span>
          ))}
        </span>
      )}
      <textarea
        ref={input}
        rows={2}
        autoFocus
        value={draft}
        placeholder={placeholder ?? T.placeholder}
        aria-label={T.message}
        aria-autocomplete="list"
        aria-expanded={picking || slashing}
        onChange={(e) => track(e.target.value, e.target.selectionStart)}
        onSelect={(e) => mention && track(e.currentTarget.value, e.currentTarget.selectionStart)}
        onKeyDown={(e) => {
          if (picking) {
            const moves: Record<string, () => void> = {
              ArrowDown: () => setHi((h) => (h + 1) % options.length),
              ArrowUp: () => setHi((h) => (h - 1 + options.length) % options.length),
              Enter: () => pickRef(options[hi]),
              Tab: () => pickRef(options[hi]),
              Escape: () => setMention(null),
            };
            if (moves[e.key]) {
              e.preventDefault();
              return moves[e.key]();
            }
          }
          if (slashing) {
            const n = commandOptions.length;
            const moves: Record<string, () => void> = {
              ArrowDown: () => setHi((h) => (h + 1) % n),
              ArrowUp: () => setHi((h) => (h - 1 + n) % n),
              Enter: () => pickCommand(commandOptions[Math.min(hi, n - 1)], true),
              Tab: () => pickCommand(commandOptions[Math.min(hi, n - 1)], false),
              Escape: () => setSlashOff(true),
            };
            if (moves[e.key] && !e.shiftKey) {
              e.preventDefault();
              return moves[e.key]();
            }
          }
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            submit();
          }
        }}
      />
      <div className="tools">
        <input
          ref={fileInput}
          type="file"
          hidden
          multiple
          accept={[...types.documents, ...(vision ? types.images : [])].map((e) => `.${e}`).join(",")}
          aria-hidden
          tabIndex={-1}
          onChange={(e) => {
            const picked = Array.from(e.target.files ?? []);
            e.target.value = "";
            addFiles(picked);
          }}
        />
        <button
          type="button"
          className="attach"
          aria-label={T.attach}
          title={vision ? T.attachVision : T.attachDoc}
          onClick={() => fileInput.current?.click()}
        >
          <svg viewBox="0 0 24 24" aria-hidden>
            <path d="M20 11.5l-8.2 8.2a4.8 4.8 0 0 1-6.8-6.8l8.2-8.2a3.2 3.2 0 0 1 4.5 4.5l-8.2 8.2a1.6 1.6 0 0 1-2.3-2.3l7.6-7.6" />
          </svg>
        </button>
        <span className="tools-gap" />
        {tools}
        {onBackground && (
          <button
            type="button"
            className="attach"
            disabled={!draft.trim() || starting}
            aria-label={K.background}
            title={K.backgroundHint}
            onClick={runInBackground}
          >
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d="M5 7h10M5 12h7M5 17h5M17 11v8M14 16l3 3 3-3" />
            </svg>
          </button>
        )}
        {busy ? (
          <button type="button" className="send is-stop" onClick={onStop} aria-label={T.stop} title={T.stop}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <rect x="7" y="7" width="10" height="10" rx="2" />
            </svg>
          </button>
        ) : (
          <button className="send" disabled={!canSend} aria-label={T.send} title={T.send}>
            <svg viewBox="0 0 24 24" aria-hidden>
              <path d="M12 19V5M6 11l6-6 6 6" />
            </svg>
          </button>
        )}
      </div>
    </form>
  );
}
