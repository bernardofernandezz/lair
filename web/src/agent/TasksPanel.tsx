import { useEffect, useState } from "react";
import type { Api, Task } from "../api";
import { parsePatch } from "./diff";
import { DiffView, Stat } from "./DiffView";
import { Modal } from "./Modal";
import { fmt, messages } from "../i18n";

const T = messages("tasks");

/** How often the list is read again while a task runs. */
const POLL_MS = 2000;

/** Background tasks: each with its status and live tail, then its diff to apply or discard. */
export function TasksPanel({ api, onClose, onApplied }: { api: Api; onClose: () => void; onApplied: () => void }) {
  const [tasks, setTasks] = useState<Task[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  const [detail, setDetail] = useState<{ task: Task; tail: string[]; patch: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tick, setTick] = useState(0);
  const running = tasks.some((t) => t.status === "running");
  useEffect(() => {
    api.tasks().then(setTasks, (e) => setError((e as Error).message));
    if (open) api.task(open).then(setDetail, () => setDetail(null));
  }, [api, open, tick]);
  useEffect(() => {
    if (!running) return;
    const t = setInterval(() => setTick((n) => n + 1), POLL_MS);
    return () => clearInterval(t);
  }, [running]);
  const act = (p: Promise<unknown>, after: () => void) => {
    setError(null);
    p.then(
      () => (after(), setTick((n) => n + 1)),
      (e) => setError((e as Error).message),
    );
  };
  const shown = detail && detail.task.id === open ? detail : null;
  return (
    <Modal title={T.tasks} onClose={onClose}>
      {tasks.length === 0 && <p className="hint">{T.none}</p>}
      <ol className="task-list">
        {tasks.map((t) => (
          <li key={t.id}>
            <button type="button" className={`ws-file task-row${t.id === open ? " is-on" : ""}`} aria-expanded={t.id === open} onClick={() => setOpen(t.id === open ? null : t.id)}>
              <span className={`task-status is-${t.status}`}>{T.status[t.status]}</span>
              <span className="task-prompt" title={t.prompt}>
                {t.prompt}
              </span>
              {t.machine && <span className="hint">{fmt(T.on, { machine: t.machine })}</span>}
              {t.status === "done" && (
                <span className="hint">
                  +{t.added} −{t.removed}
                </span>
              )}
            </button>
          </li>
        ))}
      </ol>
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
      {shown && (
        <section className="task-detail" aria-label={shown.task.prompt}>
          {shown.tail.length > 0 && <pre className="task-tail">{shown.tail.join("\n")}</pre>}
          {shown.task.error && <p className="error">{shown.task.error}</p>}
          {shown.task.answer.trim() && <p className="task-answer">{shown.task.answer.trim()}</p>}
          {parsePatch(shown.patch).map((f) => (
            <div key={f.path} className="task-file">
              <p className="ws-file">
                <code>{f.path}</code>
                <Stat hunks={f.hunks} />
              </p>
              <DiffView hunks={f.hunks} />
            </div>
          ))}
          {shown.task.status !== "running" && (
            <div className="tool-actions">
              {shown.task.status === "done" && shown.patch && (
                <button type="button" onClick={() => act(api.applyTask(shown.task.id), onApplied)}>
                  {T.apply}
                </button>
              )}
              <button type="button" className="ghost" onClick={() => act(api.discardTask(shown.task.id), () => setOpen(null))}>
                {T.discard}
              </button>
            </div>
          )}
        </section>
      )}
    </Modal>
  );
}
