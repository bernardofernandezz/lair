import { isValidElement, useEffect, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type ReactElement, type ReactNode } from "react";
import Markdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { ToolCard } from "./agent/ToolCard";
import { ReceiptCard } from "./agent/ReceiptCard";
import { citedIn, domain, linkCitations, sourcesOf, type Source } from "./agent/sources";
import { MAX_CANVASES, SceneCard } from "./scene/SceneCard";
import { splitMessage, type Segment } from "./scene/split";
import { convPath } from "./api";
import { hasText, type AssistantTurn, type Attached, type Turn } from "./parts";
import { fmt, messages } from "./i18n";

const T = messages("turns");
const C = messages("code");

type Props = {
  turns: Turn[];
  live: boolean;
  loading: string | false;
  onDecide: (callId: string, allow: boolean, always: boolean) => void;
  /** Per tool call that can be undone, how many file edits undoing it reverts. */
  undoable?: Map<string, number>;
  onUndo?: (n: number) => void;
  fileUrl: (id: string) => Promise<string>;
  onOpen: (id: string) => void;
  /** Code mode: the steps before the final answer fold into one "Worked for" row. */
  grouped?: boolean;
};

function Thumb({ a, fileUrl }: { a: Attached; fileUrl: Props["fileUrl"] }) {
  const [src, setSrc] = useState(a.src ?? null);
  useEffect(() => {
    if (a.src || !a.id) return;
    let url: string | null = null;
    let live = true;
    fileUrl(a.id).then((u) => (live ? setSrc((url = u)) : URL.revokeObjectURL(u)), () => {});
    return () => {
      live = false;
      if (url) URL.revokeObjectURL(url);
    };
  }, [a.src, a.id, fileUrl]);
  return (
    <span className="thumb" title={a.name}>
      {src ? <img src={src} alt={a.name} loading="lazy" /> : <span className="thumb-missing">{a.name}</span>}
    </span>
  );
}

/** Framed code block with language indicator and one-click copy. */
function CodeBlock({ children }: ComponentProps<"pre">) {
  const [copied, setCopied] = useState(false);
  let lang = "";
  let raw = "";
  if (isValidElement(children)) {
    const el = children as ReactElement<{ className?: string; children?: unknown }>;
    const match = /language-([^\s]+)/.exec(el.props.className ?? "");
    if (match) lang = match[1];
    raw = typeof el.props.children === "string" ? el.props.children.replace(/\n$/, "") : "";
  }

  function copy() {
    if (!raw) return;
    navigator.clipboard?.writeText(raw).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    }, () => {});
  }

  return (
    <div className="code-block">
      <div className="code-head">
        <span className="code-lang">{lang || T.code}</span>
        {raw && (
          <button type="button" className="code-copy" onClick={copy}>
            {copied ? T.copied : T.copy}
          </button>
        )}
      </div>
      <pre>{children}</pre>
    </div>
  );
}

export function Turns({ turns, live, loading, onDecide, undoable, onUndo, fileUrl, onOpen, grouped }: Props) {
  const segments = useMemo(
    () => turns.map((t) => (t.role === "assistant" ? t.parts.map((p) => (p.kind === "text" ? splitMessage(p.text) : [])) : [])),
    [turns],
  );
  let scenes = 0;
  return (
    <ol className="turns">
      {turns.map((t, i) => {
        if (t.role === "user") {
          return (
            <li key={i} className="turn user">
              {t.attachments?.some((a) => a.image) && (
                <span className="thumbs">
                  {t.attachments.filter((a) => a.image).map((a, j) => (
                    <Thumb key={`${j}-${a.name}`} a={a} fileUrl={fileUrl} />
                  ))}
                </span>
              )}
              {(!!t.refs?.length || t.attachments?.some((a) => !a.image)) && (
                <span className="ref-chips">
                  {t.refs?.map((r) => (
                    <a
                      key={r.id}
                      className="ref-chip"
                      href={convPath(r.id)}
                      onClick={(e) => {
                        if (e.metaKey || e.ctrlKey || e.shiftKey) return;
                        e.preventDefault();
                        onOpen(r.id);
                      }}
                    >
                      <span>{r.title}</span>
                    </a>
                  ))}
                  {t.attachments?.filter((a) => !a.image).map((a, j) => (
                    <span key={`${j}-${a.name}`} className="ref-chip is-file" title={T.attached}>
                      <svg viewBox="0 0 24 24" aria-hidden>
                        <path d="M7 5h7l5 5v9a1 1 0 0 1-1 1H7a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1zM13 5v6h6" />
                      </svg>
                      <span>{a.name}</span>
                    </span>
                  ))}
                </span>
              )}
              {t.content && <div className="user-bubble">{t.content}</div>}
            </li>
          );
        }
        const first = scenes;
        scenes += segments[i].flat().filter((s) => s.kind === "scene").length;
        const isLive = live && i === turns.length - 1;
        return (
          <Reply
            key={i}
            turn={t}
            segments={segments[i]}
            sceneStart={first}
            live={isLive}
            loading={loading}
            onDecide={onDecide}
            undoable={undoable}
            onUndo={onUndo}
            grouped={grouped}
          />
        );
      })}
    </ol>
  );
}

function Reply({
  turn,
  segments,
  sceneStart,
  live,
  loading,
  onDecide,
  undoable,
  onUndo,
  grouped,
}: {
  turn: AssistantTurn;
  segments: Segment[][];
  sceneStart: number;
  live: boolean;
  loading: string | false;
  onDecide: Props["onDecide"];
  undoable: Props["undoable"];
  onUndo: Props["onUndo"];
  grouped?: boolean;
}) {
  const thinking = live && !hasText(turn) && !turn.parts.some((p) => p.kind === "tool");
  const sources = useMemo(() => sourcesOf(turn.parts), [turn.parts]);
  const text = turn.parts.map((p) => (p.kind === "text" ? p.text : "")).join("\n");
  const cited = citedIn(text, sources);
  const listed = (cited.length ? cited : [...sources.keys()]).map((n) => sources.get(n)!);
  const components = useMemo(
    () => ({
      a: ({ href, children, node: _, ...rest }: ComponentProps<"a"> & { node?: unknown }) => {
        const src = href?.startsWith("#src-") ? sources.get(Number(href.slice(5))) : undefined;
        return src ? <Cite source={src} /> : <a href={href} {...rest}>{children}</a>;
      },
      pre: CodeBlock,
    }),
    [sources],
  );
  let scene = sceneStart;
  const renderPart = (part: AssistantTurn["parts"][number], j: number) =>
    part.kind === "tool" ? (
      <ToolCard
        key={part.step.id}
        step={part.step}
        onDecide={(allow, always) => onDecide(part.step.id, allow, always)}
        undo={undoable?.get(part.step.id)}
        onUndo={onUndo && (() => onUndo(undoable?.get(part.step.id) ?? 0))}
      />
    ) : (
      part.text.trim() && (
        <div key={j} className="answer" aria-live={live ? "polite" : undefined}>
          {segments[j].map((segment, k) =>
            segment.kind === "md" ? (
              <Markdown key={k} remarkPlugins={[remarkGfm]} components={components}>
                {linkCitations(segment.text, sources)}
              </Markdown>
            ) : (
              <SceneCard key={k} source={segment.source} closed={segment.closed} render={scene++ < MAX_CANVASES} />
            ),
          )}
        </div>
      )
    );
  // Everything up to the last tool step is the work; the text after it is the answer.
  const lastTool = grouped ? turn.parts.map((p) => p.kind).lastIndexOf("tool") : -1;
  const steps = turn.parts.slice(0, lastTool + 1);
  const reasoning = turn.reasoning && <Reasoning text={turn.reasoning} thinking={thinking} ms={turn.thinkMs} />;
  return (
    <li className="turn assistant" aria-busy={live}>
      {live && !turn.reasoning && turn.parts.length === 0 && (
        <p className="status">{loading ? T.loading + loading : T.preparing}</p>
      )}
      {lastTool < 0 && reasoning}
      {turn.skill && (
        <p className="skills" aria-label={T.skill}>
          <span className="skill">
            <span className="skill-dot" aria-hidden />
            {turn.skill.name}
          </span>
        </p>
      )}
      {lastTool >= 0 && (
        <Work
          live={live && lastTool === turn.parts.length - 1}
          waiting={steps.some((p) => p.kind === "tool" && p.step.status === "pending")}
          ms={turn.workMs}
          count={steps.filter((p) => p.kind === "tool").length}
        >
          {reasoning}
          {steps.map(renderPart)}
        </Work>
      )}
      {turn.parts.map((part, j) => (j > lastTool ? renderPart(part, j) : null))}
      {turn.receipt && <ReceiptCard receipt={turn.receipt} />}
      {!live && listed.length > 0 && (
        <p className="sources" aria-label={T.sources}>
          <span className="sources-label">{T.sources}</span>
          {listed.map((s) => (
            <Cite key={s.n} source={s} />
          ))}
        </p>
      )}
    </li>
  );
}

function Cite({ source }: { source: Source }) {
  return (
    <a className="cite" href={source.url} target="_blank" rel="noreferrer noopener" title={`${source.n}. ${source.title}`}>
      {domain(source.url)}
    </a>
  );
}

/** `45s`, `2m 5s`. */
function duration(ms: number) {
  const s = Math.max(1, Math.round(ms / 1000));
  return s < 60 ? fmt(C.seconds, { s }) : fmt(C.minutes, { m: Math.floor(s / 60), s: s % 60 });
}

/** Code mode's fold over a reply's steps: open while they run or one waits for approval, closed once done. */
function Work({ live, waiting, ms, count, children }: { live: boolean; waiting: boolean; ms?: number; count: number; children: ReactNode }) {
  const [open, setOpen] = useState(live || waiting);
  useEffect(() => {
    if (waiting) setOpen(true);
    else if (!live) setOpen(false);
  }, [live, waiting]);
  const label = live || waiting ? C.working : ms ? fmt(C.workedFor, { time: duration(ms) }) : fmt(C.steps, { n: count });
  return (
    <details className={`work${live ? " is-live" : ""}`} open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>
        <span className={live ? "thinking" : undefined}>{label}</span>
        {(live || waiting || !!ms) && <span className="work-count">{fmt(C.steps, { n: count })}</span>}
        <svg viewBox="0 0 24 24" aria-hidden>
          <path d="M9 6l6 6-6 6" />
        </svg>
      </summary>
      <div className="work-body">{children}</div>
    </details>
  );
}

function Reasoning({ text, thinking, ms }: { text: string; thinking: boolean; ms?: number }) {
  const [open, setOpen] = useState(thinking);
  const body = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!thinking) setOpen(false);
  }, [thinking]);
  useLayoutEffect(() => {
    if (thinking && body.current) body.current.scrollTop = body.current.scrollHeight;
  }, [text, thinking]);

  const label = thinking ? T.thinking : ms ? fmt(T.thought, { s: Math.max(1, Math.round(ms / 1000)) }) : T.reasoning;
  return (
    <details className={`reasoning${thinking ? " is-live" : ""}`} open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary>
        <span className={thinking ? "thinking" : undefined}>{label}</span>
      </summary>
      <div className="reasoning-body" ref={body}>
        {text.trim()}
      </div>
    </details>
  );
}
