import { useState } from "react";
import type { ToolStep } from "../parts";
import { domain, parseSources, type Source } from "./sources";
import { pick } from "../i18n";

const T = pick({
  en: { pending: "Waiting for you", running: "Running", ok: "Done", error: "Failed", denied: "Denied", awaiting: "Action waiting for approval", allow: "Allow", always: "Always in this chat", deny: "Deny", less: "Show less", all: "Show all", undo: (n: number) => (n === 1 ? "Undo this edit" : `Undo this and ${n - 1} later edits`) },
  pt: { pending: "Aguardando você", running: "Executando", ok: "Feito", error: "Falhou", denied: "Negado", awaiting: "Ação aguardando aprovação", allow: "Permitir", always: "Sempre nesta conversa", deny: "Negar", less: "Ver menos", all: "Ver tudo", undo: (n: number) => (n === 1 ? "Desfazer esta edição" : `Desfazer esta e mais ${n - 1} edições depois`) },
});

const STATUS: Record<ToolStep["status"], string> = T;

/** The server names tools in English; Portuguese UIs show these instead. One per tool in src/agent/tools.rs;
 *  a tool missing here shows the server's label. */
const LABEL = pick<Record<string, string>>({
  en: {},
  pt: {
    list_dir: "Listar pasta", read_file: "Ler arquivo", write_file: "Escrever arquivo", edit_file: "Editar arquivo",
    delete_file: "Apagar arquivo", run_command: "Rodar comando", web_search: "Buscar na web", fetch_url: "Abrir página",
    search_conversations: "Buscar conversas", search_memory: "Buscar na memória", read_conversation: "Ler conversa", list_skills: "Listar skills", save_skill: "Salvar skill", update_plan: "Plano",
    verify: "Verificar",
  },
});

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

  function decide(allow: boolean, always = false) {
    setDeciding(true);
    onDecide(allow, always);
  }

  return (
    <div className={`tool is-${step.status}`} role={pending ? "group" : undefined} aria-label={pending ? T.awaiting : undefined}>
      <details open={pending}>
        <summary>
          <span className="tool-dot" aria-hidden />
          <span className="tool-name">{LABEL[step.name] ?? step.label}</span>
          <code className="tool-subject">{step.subject}</code>
          <span className="tool-status">{STATUS[step.status]}</span>
        </summary>
        {results.length > 0 ? (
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
            ↶ {T.undo(undo)}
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
