import type { TaskSummary, TaskEvent } from "@contract";

import { eventDot, eventWords, foldedEvent, formatAge } from "./events";
import { groupTasks } from "./groups";
import { InlineText } from "./InlineText";
import { EventOnComputer, OnComputer } from "./OnComputer";
import { KeyTip } from "./Shortcuts";
import type { GlanceProps } from "./TaskGlance";

export interface DockTaskInfo {
  key: string;
  title: string;
  state: TaskSummary["state"];
}

interface TasksDockProps {
  tasks: TaskSummary[];
  waiting: number;
  keyOf: (task: TaskSummary) => string;
  expanded: boolean;
  onToggle: (event: { detail: number }) => void;
  onOpen: (task: TaskSummary) => void;
  glance: (task: TaskSummary) => GlanceProps;
  now: number;
}

export function TasksDock({ tasks, waiting, keyOf, expanded, onToggle, onOpen, glance, now }: TasksDockProps) {
  const groups = groupTasks(tasks);
  const working = groups.working.length;
  return (
    <>
      {expanded && (
        <div className="dock-list right" role="list" aria-label="Tasks">
          {tasks.length === 0 && (
            <div className="dock-row faint" role="listitem">
              <span className="title">No tasks yet</span>
            </div>
          )}
          {(
            [
              ["WAITING ON YOU", groups.waiting],
              ["WORKING", groups.working],
              ["QUEUED", groups.queued],
            ] as const
          )
            .filter(([, list]) => list.length > 0)
            .map(([label, list]) => (
              <div key={label}>
                <div className="group-label">
                  {label}
                  {list !== groups.waiting && <> &middot; {list.length}</>}
                </div>
                {list.map((task) => (
                  <div className="dock-row" key={task.id} role="listitem">
                    <button type="button" className="row-open" onClick={() => onOpen(task)} {...glance(task)}>
                      <span
                        className={`mark ${task.state === "waiting" ? "waiting" : task.state === "running" ? "working" : "queued"}`}
                      />
                      <span className="key">{keyOf(task)}</span>
                      <span className="title">{task.title}</span>
                      <OnComputer id={task.id} now={now} />
                    </button>
                  </div>
                ))}
              </div>
            ))}
          {groups.done.length > 0 && (
            <div>
              <div className="group-label">DONE &middot; {groups.done.length}</div>
            </div>
          )}
        </div>
      )}
      <div className="dock right">
        <button
          type="button"
          className="dock-line"
          onClick={(event) => {
            if (event.detail > 0) {
              event.currentTarget.blur();
            }
            onToggle(event);
          }}
          aria-expanded={expanded}
          aria-label="Tasks"
        >
          <span className="dock-label">Tasks</span>
          <b className={waiting > 0 ? "mono hot" : "mono"}>{waiting} waiting</b>
          <span className="mono">&middot; {working} working</span>
          <KeyTip id="tasks.toggle" />
        </button>
      </div>
    </>
  );
}

interface ActivityDockProps {
  activity: TaskEvent[];
  keyOfTask: (taskId: string) => string;
  expanded: boolean;
  onToggle: (event: { detail: number }) => void;
  now: number;
}

export function ActivityDock({ activity, keyOfTask, expanded, onToggle, now }: ActivityDockProps) {
  const newest = foldedEvent(activity);
  const rows = [...activity].reverse();
  const keyOfEvent = (event: TaskEvent): string =>
    event.taskId ? keyOfTask(event.taskId) : "APP";
  return (
    <>
      {expanded && (
        <div className="dock-list left" role="list" aria-label="Activity">
          {rows.map((event) => (
            <div className="dock-row" key={`${event.seq} ${event.taskId ?? ""} ${event.atMs}`} role="listitem">
              <span className="dot" style={{ background: `var(--${eventDot(event)})` }} />
              <span className="key">{keyOfEvent(event)}</span>
              <span className="title">
                <InlineText text={eventWords(event)} />
              </span>
              <EventOnComputer event={event} now={now} />
              <span className="age">{formatAge(now - event.atMs)}</span>
            </div>
          ))}
        </div>
      )}
      <div className="dock left">
        <button
          type="button"
          className="dock-line"
          onClick={(event) => {
            if (event.detail > 0) {
              event.currentTarget.blur();
            }
            onToggle(event);
          }}
          aria-expanded={expanded}
          aria-label="Activity"
        >
          {newest ? (
            <>
              <span className="dot" style={{ background: `var(--${eventDot(newest)})` }} />
              <span className="mono key">{keyOfEvent(newest)}</span>
              <span className="title">
                <InlineText text={eventWords(newest)} />
              </span>
              <EventOnComputer event={newest} now={now} brief />
              <span className="mono age">{formatAge(now - newest.atMs)}</span>
            </>
          ) : (
            <span>Quiet so far</span>
          )}
          <KeyTip id="activity.toggle" />
        </button>
      </div>
    </>
  );
}

