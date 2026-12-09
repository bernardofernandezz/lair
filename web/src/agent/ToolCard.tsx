import { useState } from "react";
import type { ToolStep } from "../parts";
import { domain, parseSources, type Source } from "./sources";
import { FILE_TOOLS, FileDiff } from "./DiffView";
import { fmt, messages } from "../i18n";

const T = messages("toolCard");

const STATUS: Record<ToolStep["status"], string> = T;

/** Tool names in the UI's language, one per tool in src/agent/tools.rs; a tool missing here shows the server's label. */
const LABEL: Record<string, string | undefined> = messages("tools");

type Props = {
  step: ToolStep;
  onDecide: (allow: boolean, always: boolean) => void;
  /** File edits undoing this step reverts (it and every later one); absent when it can't be undone. */
  undo?: number;
  onUndo?: () => void;
};

export function ToolCard({ step, onDecide, undo, onUndo }: Props) {
  const [deciding, setDeciding] = useState(false);
  const pending = step.status === "pending";
  const detail = pending ? JSON.stringify(step.arguments, null, 2) : step.output;
  const results = !pending && step.name === "web_search" ? parseSources(step.output) : [];
  const page = !pending && step.name === "fetch_url" && step.status === "ok" ? readPage(step.output) : null;
  const errors = pending ? 0 : lspErrors(step.output);
  const edited = FILE_TOOLS.has(step.name) && step.status === "ok";

  function decide(allow: boolean, always = false) {
    setDeciding(true);
    onDecide(allow, always);
  }

  return (
    <div className={`tool is-${step.status}`} role={pending ? "group" : undefined} aria-label={pending ? T.awaiting : undefined}>
      <details open={pending || edited}>
        <summary>
          <span className="tool-dot" aria-hidden />
          <span className="tool-name">{LABEL[step.name] ?? step.label}</span>
          <code className="tool-subject">{step.subject}</code>
          {errors > 0 && (
            <span className="tool-lsp" title={T.lspTitle}>
              {fmt(T.lspErrors, { n: errors })}
            </span>
          )}
          <span className="tool-status">{STATUS[step.status]}</span>
        </summary>
        {edited ? (
          <FileDiff step={step} />
        ) : results.length > 0 ? (
          <SearchResults results={results} />
        ) : page ? (
          <PageText {...page} />
        ) : (
          detail && <pre className="tool-detail">{detail}</pre>
        )}
      </details>
      {!pending && undo && onUndo && (
        <div className="tool-actions">
          <button className="ghost" onClick={onUndo}>
            ↶ {undo === 1 ? T.undoOne : fmt(T.undo, { n: undo - 1 })}
          </button>
        </div>
      )}
      {pending && (
        <div className="tool-actions">
          <button className="solid" disabled={deciding} onClick={() => decide(true)}>
            {T.allow}
          </button>
          <button className="ghost" disabled={deciding} onClick={() => decide(true, true)}>
            {T.always}
          </button>
          <button className="ghost" disabled={deciding} onClick={() => decide(false)}>
            {T.deny}
          </button>
        </div>
      )}
    </div>
  );
}

function SearchResults({ results }: { results: Source[] }) {
  return (
    <ol className="search-results">
      {results.map((r) => (
        <li key={r.n}>
          <span className="search-n">{r.n}</span>
          <a href={r.url} target="_blank" rel="noreferrer noopener">
            <span className="search-domain">{domain(r.url)}</span>
            <span className="search-title">{r.title}</span>
          </a>
          {r.snippet && <p className="search-snippet">{r.snippet}</p>}
        </li>
      ))}
    </ol>
  );
}

/** Errors a language server found in a file the agent wrote: lair adds `[lsp] server: N errors in path` lines (src/agent/lsp.rs). */
export function lspErrors(output?: string) {
  let n = 0;
  for (const m of output?.matchAll(/^\[lsp\] [^:\n]+: (\d+) errors?\b/gm) ?? []) n += Number(m[1]);
  return n;
}

/** `fetch_url` output starts with `Title: …` when the page had one. */
function readPage(output?: string) {
  if (!output) return null;
  const m = output.match(/^Title: (.*)\n\n/);
  return { title: m?.[1] ?? null, text: m ? output.slice(m[0].length) : output };
}

function PageText({ title, text }: { title: string | null; text: string }) {
  const [all, setAll] = useState(false);
  return (
    <div className="page-text">
      {title && <p className="page-title">{title}</p>}
      <pre className={`tool-detail${all ? "" : " is-clamped"}`}>{text}</pre>
      {text.length > 400 && (
        <button type="button" className="ghost page-more" onClick={() => setAll((a) => !a)}>
          {all ? T.less : T.all}
        </button>
      )}
    </div>
  );
}
