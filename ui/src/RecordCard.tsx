import { useEffect, useRef, useState } from "react";

import type { OtherComputer, TaskRecord } from "@contract";

import { SentAttachments } from "./AttachmentViewer";
import { eventDot, eventWords, formatAge } from "./events";
import { InlineText } from "./InlineText";
import { AnswerList } from "./MovePanel";
import { MoveTask } from "./MoveTask";
import { ComputerTag, OutOfReach } from "./OnComputer";
import { KeyTip } from "./Shortcuts";
import {
  builderSession,
  canMove,
  cardState,
  clockTime,
  dateTime,
  formatSpan,
  isFinished,
  latestReport,
  openCards,
  type RecordTab,
  type LinkedTask,
  movedAway,
  movedHere,
  recordStatus,
  savedStart,
  savedWork,
  steerableSession,
  type TaskRequest,
  timeline,
  transcript,
  workerLine,
} from "./record";
import { isWithTester } from "./tester";

interface RecordCardProps {
  record: TaskRecord;
  taskKey: string;
  projectName: string;
  computer?: OtherComputer | null;
  now: number;
  shownCardIds: ReadonlySet<string>;
  onClose: () => void;
  onShowCard: (cardId: string) => void;
  onRequest: (request: TaskRequest) => void;
  onSteer: (text: string) => Promise<void>;
  linkedTask: (taskId: string) => LinkedTask;
  onOpenTask: (taskId: string) => void;
  onStartAgain: () => Promise<void>;
  fullKey: string;
  onMoved: (text: string) => void;
  onMoveTried: () => void;
  onLateMoveResult: (text: string) => void;
}

const TABS: { id: RecordTab; label: string }[] = [
  { id: "info", label: "Info" },
  { id: "timeline", label: "Timeline" },
  { id: "cards", label: "Cards" },
  { id: "activity", label: "Activity" },
  { id: "worker", label: "Worker" },
];

function TaskLink({ task, onOpenTask }: { task: LinkedTask; onOpenTask: (taskId: string) => void }) {
  return (
    <button type="button" className="btn small mono" onClick={() => onOpenTask(task.id)}>
      {task.key}
    </button>
  );
}

function SavedWorkRows({
  record,
  linkedTask,
  onOpenTask,
}: Pick<RecordCardProps, "record" | "linkedTask" | "onOpenTask">) {
  const start = savedStart(record);
  const saved = savedWork(record);
  const arrived = movedHere(record);
  const left = movedAway(record);
  return (
    <>
      {start && (
        <>
          <dt>Started from</dt>
          <dd>
            <TaskLink task={linkedTask(start.fromTaskId)} onOpenTask={onOpenTask} /> The saved work of this discarded
            task. It lands on <span className="mono">{start.base}</span>.
            {start.unfinished && (
              <div className="unfinished">Includes unfinished edits that were never committed or reviewed.</div>
            )}
          </dd>
        </>
      )}
      {saved && (
        <>
          <dt>Saved work</dt>
          <dd>
            Kept when you discarded this task.
            {saved.unfinished !== false && (
              <div className="unfinished">
                {saved.unfinished ? "Includes" : "May include"} unfinished edits that were never committed or reviewed.
              </div>
            )}
          </dd>
        </>
      )}
      {arrived && (
        <>
          <dt>Moved here</dt>
          <dd>
            It was <span className="mono">{arrived.key}</span> on another computer. It lands on{" "}
            <span className="mono">{arrived.saved.base}</span>.
            {arrived.saved.head !== arrived.saved.start && (
              <div className="unfinished">Includes unfinished edits that were never committed or reviewed.</div>
            )}
          </dd>
          {arrived.report && (
            <>
              <dt>Report there</dt>
              <dd className="record-brief">{arrived.report}</dd>
            </>
          )}
          {arrived.answers.length > 0 && (
            <>
              <dt>Answered there</dt>
              <dd>
                <AnswerList answers={arrived.answers} />
              </dd>
            </>
          )}
        </>
      )}
      {left && (
        <>
          <dt>Moved away</dt>
          <dd>
            {left.computer ? `Sent to ${left.computer}` : <>Sent to <span className="mono">{left.repo}</span></>}. The work is also kept here at{" "}
            <span className="mono">{left.keptRef}</span>.
          </dd>
        </>
      )}
      {record.startedAgainAs.length > 0 && (
        <>
          <dt>{left ? "Taken back as" : "Started again as"}</dt>
          <dd className="record-links">
            {record.startedAgainAs.map((id) => (
              <TaskLink key={id} task={linkedTask(id)} onOpenTask={onOpenTask} />
            ))}
          </dd>
        </>
      )}
    </>
  );
}

function InfoTab({
  record,
  projectName,
  now,
  linkedTask,
  onOpenTask,
}: Pick<RecordCardProps, "record" | "projectName" | "now" | "linkedTask" | "onOpenTask">) {
  const task = record.task;
  const session = builderSession(record);
  const report = latestReport(record);
  const open = openCards(record).length;
  const files = record.attachments ?? [];
  const got = record.sentAttachments ?? [];
  const sent = files.filter((file) => got.includes(file.id));
  const unsent = files.filter((file) => !got.includes(file.id));
  return (
    <dl className="record-grid">
      <dt>Brief</dt>
      <dd className="record-brief">{task.brief || "No brief recorded."}</dd>
      <SavedWorkRows record={record} linkedTask={linkedTask} onOpenTask={onOpenTask} />
      {sent.length > 0 && (
        <>
          <dt>Attached</dt>
          <dd>
            <SentAttachments attachments={sent} />
          </dd>
        </>
      )}
      {unsent.length > 0 && (
        <>
          <dt>Not sent</dt>
          <dd>
            <SentAttachments attachments={unsent} />
            <span className="faint">The worker has not got {unsent.length === 1 ? "this file" : "these files"}.</span>
          </dd>
        </>
      )}
      <dt>Latest</dt>
      <dd>
        {report ? (
          <>
            <InlineText text={report.text} />
            <span className="record-age">{formatAge(now - report.atMs)}</span>
          </>
        ) : (
          <span className="faint">No report from the worker yet.</span>
        )}
      </dd>
      <dt>Worker</dt>
      <dd>
        {session ? (
          <span className="mono">
            {session.agent} &middot; {session.usedModel ?? session.model}
            {session.mode ? ` · ${session.mode}` : ""} &middot; {session.state}
          </span>
        ) : (
          <span className="faint">None yet</span>
        )}
      </dd>
      <dt>Worktree</dt>
      <dd className="mono record-path">{session?.worktreePath ?? <span className="faint">None</span>}</dd>
      <dt>Project</dt>
      <dd>{projectName}</dd>
      <dt>Cards</dt>
      <dd>
        {record.cards.length === 0 ? (
          <span className="faint">None</span>
        ) : (
          `${record.cards.length} sent · ${open} open`
        )}
      </dd>
      <dt>Opened</dt>
      <dd className="mono">{dateTime(task.createdAtMs)}</dd>
      <dt>Changed</dt>
      <dd className="mono">{changedAgo(now - task.updatedAtMs)}</dd>
    </dl>
  );
}

function changedAgo(ageMs: number): string {
  const age = formatAge(ageMs);
  return age === "now" ? age : `${age} ago`;
}

function TimelineTab({ record, now }: { record: TaskRecord; now: number }) {
  const view = timeline(record, now);
  if (!view.recorded) {
    return <div className="record-empty">No state changes were recorded for this task.</div>;
  }
  const span = Math.max(view.endMs - view.startMs, 1);
  const hasReview = view.lanes.some(
    (lane) => (lane.id === "review" || lane.id === "combinedReview") && lane.totalMs > 0,
  );
  return (
    <div className="timeline">
      <div className="timeline-head">
        <b className="mono">{formatSpan(view.endMs - view.startMs)}</b>{" "}
        {view.open ? "since it was opened, still going" : "from opened to settled"}
      </div>
      <div className="timeline-axis mono" aria-hidden="true">
        <span>{clockTime(view.startMs)}</span>
        <span>{view.open ? "now" : clockTime(view.endMs)}</span>
      </div>
      <div role="list" aria-label="Timeline lanes">
        {view.lanes.map((lane) => (
          <div className={`lane ${lane.id}`} role="listitem" key={lane.id}>
            <span className="lane-label">{lane.label}</span>
            <span className="lane-track">
              {lane.segments.map((segment) => (
                <span
                  key={segment.startMs}
                  className="lane-bar"
                  style={{
                    left: `${((segment.startMs - view.startMs) / span) * 100}%`,
                    width: `${Math.max(((segment.endMs - segment.startMs) / span) * 100, 0.6)}%`,
                  }}
                />
              ))}
            </span>
            <span className="lane-total mono">{formatSpan(lane.totalMs)}</span>
          </div>
        ))}
      </div>
      {hasReview && <div className="timeline-note">Review time runs alongside the other lanes.</div>}
    </div>
  );
}

function CardsTab({
  record,
  now,
  shownCardIds,
  onShowCard,
}: {
  record: TaskRecord;
  now: number;
  shownCardIds: ReadonlySet<string>;
  onShowCard: (cardId: string) => void;
}) {
  if (record.cards.length === 0) {
    return <div className="record-empty">This task has not sent any cards.</div>;
  }
  return (
    <div role="list" aria-label="Cards" className="record-list">
      {record.cards.map((card) => (
        <div className="record-card-row" role="listitem" key={card.id}>
          <span className={`kind ${card.purpose}`}>{card.purpose.toUpperCase()}</span>
          <span className="title">{card.title}</span>
          <span className="record-card-state">{cardState(card)}</span>
          <span className="record-age">{formatAge(now - card.createdAtMs)}</span>
          {shownCardIds.has(card.id) && (
            <button type="button" className="btn small" onClick={() => onShowCard(card.id)}>
              Open
            </button>
          )}
        </div>
      ))}
    </div>
  );
}

function ActivityTab({ record, now }: { record: TaskRecord; now: number }) {
  const rows = [...record.events].reverse();
  if (rows.length === 0) {
    return <div className="record-empty">Nothing has happened on this task yet.</div>;
  }
  return (
    <div role="list" aria-label="Task activity" className="record-list">
      {rows.map((event) => (
        <div className="dock-row record-activity-row" key={event.seq} role="listitem">
          <span className="dot" style={{ background: `var(--${eventDot(event)})` }} />
          <span className="title">
            <InlineText text={eventWords(event)} />
          </span>
          <span className="age">{formatAge(now - event.atMs)}</span>
        </div>
      ))}
    </div>
  );
}

function WorkerTab({
  away,
  record,
  shownCardIds,
  onShowCard,
  onSteer,
}: {
  away: boolean;
  record: TaskRecord;
  shownCardIds: ReadonlySet<string>;
  onShowCard: (cardId: string) => void;
  onSteer: (text: string) => Promise<void>;
}) {
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const lines = transcript(record);
  const listRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const list = listRef.current;
    if (list) {
      list.scrollTop = list.scrollHeight;
    }
  }, [lines.length]);
  const steerable = steerableSession(record) !== null && !isFinished(record.task.state);
  const tone = recordStatus(record.task.state).tone;
  const send = () => {
    const text = draft.trim();
    if (!text || sending) {
      return;
    }
    setSending(true);
    onSteer(text)
      .then(() => setDraft(""))
      .catch(() => {})
      .finally(() => setSending(false));
  };
  return (
    <div className="worker">
      <div ref={listRef} className="transcript" role="list" aria-label="Worker transcript">
        {lines.length === 0 && <div className="record-empty">The worker has not said anything yet.</div>}
        {lines.map((line) => {
          switch (line.kind) {
            case "brief":
              return (
                <details className="line brief" role="listitem" key={line.key}>
                  <summary>Brief sent to the worker</summary>
                  <div className="brief-text">{line.text}</div>
                </details>
              );
            case "steer":
              return (
                <div className="line steer" role="listitem" key={line.key}>
                  <span className="mark-label">STEERED</span> {line.text}
                </div>
              );
            case "said":
              return (
                <div className="line said" role="listitem" key={line.key}>
                  <InlineText text={line.text} />
                </div>
              );
            case "status":
              return (
                <div className="line status" role="listitem" key={line.key}>
                  <span className="mark-label">{recordStatus(line.state).label}</span> <InlineText text={line.text} />
                </div>
              );
            case "stopped":
              return (
                <div className="line stopped" role="listitem" key={line.key}>
                  Stopped: {line.text}
                </div>
              );
            case "card":
              return (
                <div className="line card-mention" role="listitem" key={line.key}>
                  <span className={`kind ${line.card?.purpose ?? "note"}`}>
                    {(line.card?.purpose ?? "card").toUpperCase()}
                  </span>
                  <span className="title">{line.card?.title ?? "A card"}</span>
                  {shownCardIds.has(line.cardId) ? (
                    <button type="button" className="btn small" onClick={() => onShowCard(line.cardId)}>
                      Open
                    </button>
                  ) : (
                    <span className="record-card-state">{line.card ? cardState(line.card) : ""}</span>
                  )}
                </div>
              );
          }
        })}
      </div>
      <div className={`worker-status ${tone}`}>
        <span className="status-dot" aria-hidden="true" />
        {workerLine(record)}
      </div>
      <div className="steer-field">
        <span className="mono" aria-hidden="true">&rsaquo;</span>
        <input
          value={draft}
          disabled={!steerable || sending || away}
          onChange={(event) => setDraft(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter" && !event.ctrlKey && !event.altKey && !event.metaKey) {
              event.preventDefault();
              send();
            }
          }}
          placeholder={steerable ? "Steer the worker" : "No worker to steer"}
          aria-label="Steer the worker"
        />
        <span className="k mono">Enter</span>
      </div>
    </div>
  );
}

export function RecordCard({
  record,
  taskKey,
  projectName,
  computer = null,
  now,
  shownCardIds,
  onClose,
  onShowCard,
  onRequest,
  onSteer,
  linkedTask,
  onOpenTask,
  onStartAgain,
  fullKey,
  onMoved,
  onMoveTried,
  onLateMoveResult,
}: RecordCardProps) {
  const [tab, setTab] = useState<RecordTab>("info");
  const [starting, setStarting] = useState(false);
  const [moving, setMoving] = useState(false);
  const continued = record.startedAgainAs.map(linkedTask).find((task) => !task.finished) ?? null;
  const canStartAgain = savedWork(record) !== null && continued === null;
  const task = record.task;
  const away = computer !== null && !computer.reachable;
  const status = recordStatus(task.state, isWithTester(task.id, record.cards));
  const finished = isFinished(task.state);
  const firstOpen = openCards(record).find((card) => shownCardIds.has(card.id)) ?? null;
  return (
    <div className="stack">
      <article className="card record enter" role="dialog" aria-label={`Task ${taskKey}`}>
        <div className="row">
          <span className={`kind state ${status.tone}`}>{status.label}</span>
          <span className="key">{taskKey}</span>
          <ComputerTag computer={computer} now={now} />
          <span style={{ flex: 1 }} />
          <div className="card-tools">
            <button type="button" className="tool-btn" aria-label="Close task record" onClick={onClose}>
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
                <path d="m2 2 8 8M10 2l-8 8" />
              </svg>
              <KeyTip name="Close task record" />
            </button>
          </div>
        </div>
        <h3>{task.title}</h3>
        {computer && away && <OutOfReach computer={computer} now={now} />}
        {moving && !finished && !away ? (
          <MoveTask
            record={record}
            taskKey={fullKey}
            computer={computer}
            now={now}
            onMoved={onMoved}
            onTried={onMoveTried}
            onLateResult={onLateMoveResult}
            onCancel={() => setMoving(false)}
          />
        ) : (
          <>
            <div className="tabs" role="tablist" aria-label="Task record">
              {TABS.map((item) => (
                <button
                  key={item.id}
                  type="button"
                  role="tab"
                  aria-selected={tab === item.id}
                  className={tab === item.id ? "tab active" : "tab"}
                  onClick={() => setTab(item.id)}
                >
                  {item.label}
                  {item.id === "cards" && record.cards.length > 0 && (
                    <span className="tab-count mono">{record.cards.length}</span>
                  )}
                </button>
              ))}
            </div>
            <div className={`record-body ${tab}`} role="tabpanel">
              {tab === "info" && (
                <InfoTab
                  record={record}
                  projectName={projectName}
                  now={now}
                  linkedTask={linkedTask}
                  onOpenTask={onOpenTask}
                />
              )}
              {tab === "timeline" && <TimelineTab record={record} now={now} />}
              {tab === "cards" && (
                <CardsTab record={record} now={now} shownCardIds={shownCardIds} onShowCard={onShowCard} />
              )}
              {tab === "activity" && <ActivityTab record={record} now={now} />}
              {tab === "worker" && (
                <WorkerTab away={away} record={record} shownCardIds={shownCardIds} onShowCard={onShowCard} onSteer={onSteer} />
              )}
            </div>
            <div className="acts record-acts">
              {!finished && (
                <button type="button" className="btn danger" disabled={away} onClick={() => onRequest("cancel")}>
                  Cancel task
                </button>
              )}
              <span style={{ flex: 1 }} />
              {canMove(record) && (
                <button type="button" className="btn secondary" disabled={away} onClick={() => setMoving(true)}>
                  Move to a computer
                </button>
              )}
              {!finished && (
                <button type="button" className="btn secondary" disabled={away} onClick={() => onRequest("done")}>
                  Mark done
                </button>
              )}
              {canStartAgain && (
                <button
                  type="button"
                  className={`btn ${firstOpen ? "secondary" : "primary"}`}
                  disabled={starting || away}
                  onClick={() => {
                    setStarting(true);
                    onStartAgain().finally(() => setStarting(false));
                  }}
                >
                  Start again
                </button>
              )}
              {firstOpen && (
                <button type="button" className="btn primary" onClick={() => onShowCard(firstOpen.id)}>
                  Open card
                </button>
              )}
            </div>
          </>
        )}
      </article>
    </div>
  );
}
