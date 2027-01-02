import { useEffect, useState } from "react";

import type { MovedTask, MovedTasks as MovedTaskList, OpenMovedTask, Project } from "@contract";

import { formatAge } from "./events";
import { errorText } from "./ipc";
import { AnswerList, fileSize } from "./MovePanel";
import { KeyTip } from "./Shortcuts";
import { useIsMounted } from "./useIsMounted";
import { visibleString, VisibleText } from "./VisibleText";

interface MovedTasksProps {
  projects: Project[];
  now: number;
  load: () => Promise<MovedTaskList>;
  onOpen: (input: OpenMovedTask) => Promise<void>;
  onLateError: (text: string) => void;
  onClose: () => void;
}

interface RowProps {
  task: MovedTask;
  projectName: string;
  now: number;
  onOpen: (input: OpenMovedTask) => Promise<void>;
  onLateError: (text: string) => void;
}

function MovedTaskRow({ task, projectName, now, onOpen, onLateError }: RowProps) {
  const [opening, setOpening] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const isMounted = useIsMounted();
  const open = () => {
    setOpening(true);
    setError(null);
    onOpen({ projectId: task.projectId, id: task.id })
      .catch((cause: unknown) => {
        if (isMounted()) {
          setError(errorText(cause));
        } else {
          onLateError(`${visibleString(task.title)}: ${errorText(cause)}`);
        }
      })
      .finally(() => setOpening(false));
  };
  const age = formatAge(now - task.sentAtMs);
  return (
    <div className="schedule-row" role="listitem" aria-label={task.title}>
      <div className="schedule-main">
        <div className="schedule-name">
          <span className="title">
            <VisibleText text={task.title} />
          </span>
          <span className="schedule-project">{projectName}</span>
        </div>
        <div className="schedule-rule">
          Was <span className="mono">{task.key}</span> on the other computer &middot; lands on{" "}
          <span className="mono">{task.base}</span> &middot; sent {age === "now" ? age : `${age} ago`}
        </div>
        {task.unfinished && <div className="unfinished">Includes edits that were never committed or reviewed.</div>}
        <details className="moved-details">
          <summary>Brief, answers and files</summary>
          <div className="move-text">
            <VisibleText text={task.brief || "No brief recorded."} keep={"\n\t"} />
          </div>
          {task.answers.length > 0 && <AnswerList answers={task.answers} />}
          {task.report && (
            <div className="move-text">
              Last report: <VisibleText text={task.report} keep={"\n\t"} />
            </div>
          )}
          {task.attachments.length > 0 && (
            <ul className="move-list">
              {task.attachments.map((file, index) => (
                <li key={index}>
                  <VisibleText text={file.name} /> ({fileSize(file.sizeBytes)})
                </li>
              ))}
            </ul>
          )}
        </details>
        {error && (
          <div className="schedule-error" role="alert">
            {error}
          </div>
        )}
      </div>
      <div className="schedule-actions">
        <button
          type="button"
          className="btn primary small"
          disabled={opening}
          aria-label={`Open ${task.title} here`}
          onClick={open}
        >
          {opening ? "Opening…" : "Open here"}
        </button>
      </div>
    </div>
  );
}

export function MovedTasks({ projects, now, load, onOpen, onLateError, onClose }: MovedTasksProps) {
  const [found, setFound] = useState<MovedTaskList | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const names = new Map(projects.map((project) => [project.id, project.name]));
  const nameOf = (id: string) => names.get(id) ?? "Unknown project";

  useEffect(() => {
    let current = true;
    load()
      .then((next) => {
        if (current) {
          setFound(next);
        }
      })
      .catch((cause: unknown) => {
        if (current) {
          setError(errorText(cause));
        }
      });
    return () => {
      current = false;
    };
  }, [load, attempt]);

  const checking = found === null && error === null;
  const checkAgain = () => {
    setFound(null);
    setError(null);
    setAttempt((count) => count + 1);
  };

  return (
    <div className="stack">
      <article className="card schedules" role="dialog" aria-label="Moved tasks">
        <div className="row">
          <span className="board-heading">Moved tasks</span>
          <span style={{ flex: 1 }} />
          <button type="button" className="btn ghost small" disabled={checking} onClick={checkAgain}>
            Check again
          </button>
          <div className="card-tools">
            <button type="button" className="tool-btn" aria-label="Close moved tasks" onClick={onClose}>
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
                <path d="m2 2 8 8M10 2l-8 8" />
              </svg>
              <KeyTip name="Close moved tasks" />
            </button>
          </div>
        </div>
        <div className="board-body" aria-busy={checking}>
          {checking && <div className="board-empty">Asking GitHub…</div>}
          {error && (
            <div className="schedule-error" role="alert">
              {error}
            </div>
          )}
          {found?.problems.map((problem, index) => (
            <div className="schedule-error" role="alert" key={index}>
              {nameOf(problem.projectId)}: <VisibleText text={problem.message} />
            </div>
          ))}
          {found && found.tasks.length === 0 && (
            <div className="board-empty">
              No moved tasks are waiting. On the other computer, open a task, press Move to a computer and choose Through GitHub.
            </div>
          )}
          {found && found.tasks.length > 0 && (
            <div role="list" aria-label="Moved tasks waiting">
              {found.tasks.map((task) => (
                <MovedTaskRow
                  key={`${task.projectId} ${task.id}`}
                  task={task}
                  projectName={nameOf(task.projectId)}
                  now={now}
                  onOpen={onOpen}
                  onLateError={onLateError}
                />
              ))}
            </div>
          )}
        </div>
      </article>
    </div>
  );
}
