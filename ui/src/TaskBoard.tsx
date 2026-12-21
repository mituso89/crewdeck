import type { Task } from "@contract";

import { groupTasks } from "./groups";
import { KeyHint } from "./Shortcuts";

interface TaskBoardProps {
  tasks: Task[];
  keyOf: (task: Task) => string;
  onClose: (event: { detail: number }) => void;
  onOpen: (task: Task) => void;
}

function markClass(state: Task["state"]): string {
  if (state === "waiting") {
    return "mark waiting";
  }
  if (state === "running") {
    return "mark working";
  }
  if (state === "queued") {
    return "mark queued";
  }
  return "mark done";
}

interface RowProps {
  task: Task;
  keyOf: (task: Task) => string;
  onOpen: (task: Task) => void;
}

function Row({ task, keyOf, onOpen }: RowProps) {
  return (
    <div className="board-row" role="listitem">
      <button type="button" className="row-open" onClick={() => onOpen(task)}>
        <span className={markClass(task.state)} />
        <span className="key">{keyOf(task)}</span>
        <span className="title">{task.title}</span>
        {(task.state === "failed" || task.state === "cancelled") && (
          <span className="board-outcome">{task.state}</span>
        )}
      </button>
    </div>
  );
}

interface GroupProps {
  label: string;
  tasks: Task[];
  keyOf: (task: Task) => string;
  onOpen: (task: Task) => void;
}

function Group({ label, tasks, keyOf, onOpen }: GroupProps) {
  return (
    <div className="board-group">
      <div className="board-label">
        {label} &middot; {tasks.length}
      </div>
      <div role="list" aria-label={label}>
        {tasks.map((task) => (
          <Row key={task.id} task={task} keyOf={keyOf} onOpen={onOpen} />
        ))}
      </div>
    </div>
  );
}

export function TaskBoard({ tasks, keyOf, onClose, onOpen }: TaskBoardProps) {
  const groups = groupTasks(tasks);
  return (
    <div className="stack">
      <article className="card maximized board" role="dialog" aria-label="Task board">
        <div className="row">
          <span className="board-heading">Task board</span>
          <span style={{ flex: 1 }} />
          <div className="card-tools">
            <button type="button" className="tool-btn" aria-label="Close task board" onClick={onClose}>
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
                <path d="m2 2 8 8M10 2l-8 8" />
              </svg>
              <KeyHint id="board.toggle" />
            </button>
          </div>
        </div>
        {tasks.length === 0 ? (
          <div className="board-empty">No tasks yet.</div>
        ) : (
          <div className="board-body">
            {groups.waiting.length > 0 && (
              <Group label="Waiting on you" tasks={groups.waiting} keyOf={keyOf} onOpen={onOpen} />
            )}
            <div className="board-columns">
              <Group label="Queued" tasks={groups.queued} keyOf={keyOf} onOpen={onOpen} />
              <Group label="Working" tasks={groups.working} keyOf={keyOf} onOpen={onOpen} />
              <Group label="Done" tasks={groups.done} keyOf={keyOf} onOpen={onOpen} />
            </div>
          </div>
        )}
      </article>
    </div>
  );
}
