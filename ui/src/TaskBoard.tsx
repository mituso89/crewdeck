import type { Task } from "@contract";

import { groupTasks } from "./groups";

export interface BoardColumns {
  waiting: Task[];
  queued: Task[];
  working: Task[];
  done: Task[];
}

export function boardColumns(tasks: Task[]): BoardColumns {
  const groups = groupTasks(tasks);
  return {
    waiting: groups.waiting,
    queued: groups.queued,
    working: groups.working,
    done: groups.done,
  };
}

interface TaskBoardProps {
  tasks: Task[];
  keyOf: (task: Task) => string;
  onClose: () => void;
}

function Tile({ task, keyOf }: { task: Task; keyOf: (task: Task) => string }) {
  return (
    <div className={`board-tile ${task.state}`}>
      <span className="key">{keyOf(task)}</span>
      <span className="title">{task.title}</span>
      {(task.state === "failed" || task.state === "cancelled") && (
        <span className="board-outcome">{task.state}</span>
      )}
    </div>
  );
}

export function TaskBoard({ tasks, keyOf, onClose }: TaskBoardProps) {
  const columns = boardColumns(tasks);
  return (
    <div className="board-card" role="dialog" aria-label="Task board">
      <div className="board-head">
        <span className="board-heading">Task board</span>
        <button type="button" className="icon-btn" aria-label="Close task board" onClick={onClose}>
          <svg width="13" height="13" viewBox="0 0 13 13" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
            <path d="m2 2 9 9M11 2l-9 9" />
          </svg>
        </button>
      </div>
      {tasks.length === 0 ? (
        <div className="board-empty">No tasks yet.</div>
      ) : (
        <div className="board-body">
          {columns.waiting.length > 0 && (
            <div className="board-strip">
              <div className="board-label">Waiting on you</div>
              <div className="board-tiles">
                {columns.waiting.map((task) => (
                  <Tile key={task.id} task={task} keyOf={keyOf} />
                ))}
              </div>
            </div>
          )}
          <div className="board-columns">
            {(
              [
                ["Queued", columns.queued],
                ["Working", columns.working],
                ["Done", columns.done],
              ] as const
            ).map(([label, list]) => (
              <div className="board-column" key={label}>
                <div className="board-label">
                  {label} <span className="mono count">{list.length}</span>
                </div>
                <div className="board-tiles">
                  {list.map((task) => (
                    <Tile key={task.id} task={task} keyOf={keyOf} />
                  ))}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}
