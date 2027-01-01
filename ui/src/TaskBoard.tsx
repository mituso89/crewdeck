import { useContext } from "react";

import type { TaskSummary } from "@contract";

import { formatAge } from "./events";
import { groupTasks } from "./groups";
import { OnComputer, OutOfReach } from "./OnComputer";
import { OthersContext } from "./others";
import { KeyTip } from "./Shortcuts";

function markClass(state: TaskSummary["state"]): string {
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

interface RowContext {
  keyOf: (task: TaskSummary) => string;
  projectNameOf: (task: TaskSummary) => string;
  isWithTester: (task: TaskSummary) => boolean;
  now: number;
  onOpen: (task: TaskSummary) => void;
}

interface RowProps extends RowContext {
  task: TaskSummary;
}

function Row({ task, keyOf, projectNameOf, isWithTester, now, onOpen }: RowProps) {
  return (
    <div className="board-row" role="listitem">
      <button type="button" className="row-open" onClick={() => onOpen(task)}>
        <span className={markClass(task.state)} />
        <span className="key">{keyOf(task)}</span>
        <span className="board-text">
          <span className="title" title={task.title}>{task.title}</span>
          <span className="board-facts">
            <span className="board-project">{projectNameOf(task)}</span>
            <OnComputer id={task.id} now={now} />
            {(task.state === "failed" || task.state === "cancelled") && (
              <span className="board-outcome">{task.state}</span>
            )}
            {task.state === "waiting" && isWithTester(task) && <span className="board-outcome">With the tester</span>}
            <span className="board-age">{formatAge(now - task.updatedAtMs)}</span>
          </span>
        </span>
      </button>
    </div>
  );
}

interface GroupProps extends RowContext {
  label: string;
  counted?: boolean;
  tasks: TaskSummary[];
}

function Group({ label, counted = true, tasks, ...row }: GroupProps) {
  return (
    <div className="board-group">
      <div className="board-label">
        {label}
        {counted && <> &middot; {tasks.length}</>}
      </div>
      <div role="list" aria-label={label}>
        {tasks.map((task) => (
          <Row key={task.id} task={task} {...row} />
        ))}
      </div>
    </div>
  );
}

interface TaskBoardProps extends RowContext {
  tasks: TaskSummary[];
  onClose: (event: { detail: number }) => void;
  onMoved: () => void;
}

export function TaskBoard({ tasks, keyOf, projectNameOf, isWithTester, now, onClose, onMoved, onOpen }: TaskBoardProps) {
  const groups = groupTasks(tasks);
  const away = useContext(OthersContext).list.filter((computer) => !computer.reachable);
  const row = { keyOf, projectNameOf, isWithTester, now, onOpen };
  return (
    <div className="stack wide">
      <article className="card maximized board" role="dialog" aria-label="Task board">
        <div className="row">
          <span className="board-heading">Task board</span>
          <span style={{ flex: 1 }} />
          <button type="button" className="btn ghost small" onClick={onMoved}>
            Moved tasks
          </button>
          <div className="card-tools">
            <button type="button" className="tool-btn" aria-label="Close task board" onClick={onClose}>
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
                <path d="m2 2 8 8M10 2l-8 8" />
              </svg>
              <KeyTip id="board.toggle" name="Close task board" />
            </button>
          </div>
        </div>
        {away.map((computer) => (
          <OutOfReach key={computer.id} computer={computer} now={now} />
        ))}
        {tasks.length === 0 ? (
          <div className="board-empty">No tasks yet.</div>
        ) : (
          <div className="board-body">
            {groups.waiting.length > 0 && (
              <Group label="Waiting on you" counted={false} tasks={groups.waiting} {...row} />
            )}
            <div className="board-columns">
              <Group label="Queued" tasks={groups.queued} {...row} />
              <Group label="Working" tasks={groups.working} {...row} />
              <Group label="Done" tasks={groups.done} {...row} />
            </div>
          </div>
        )}
      </article>
    </div>
  );
}
