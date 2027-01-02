import type { AgentSession, Card, MovedHere, TaskSummary, TaskRecord, TaskState } from "@contract";

import { eventWords, isHeldBack } from "./events";

export type RecordTab = "info" | "timeline" | "cards" | "activity" | "worker";

export type StatusTone = "hot" | "accent" | "idle" | "done" | "danger";

export function recordStatus(state: TaskState, withTester = false): { label: string; tone: StatusTone } {
  switch (state) {
    case "waiting":
      if (withTester) {
        return { label: "WITH THE TESTER", tone: "hot" };
      }
      return { label: "WAITING ON YOU", tone: "hot" };
    case "running":
      return { label: "WORKING", tone: "accent" };
    case "queued":
      return { label: "QUEUED", tone: "idle" };
    case "done":
      return { label: "DONE", tone: "done" };
    case "failed":
      return { label: "FAILED", tone: "danger" };
    case "cancelled":
      return { label: "CANCELLED", tone: "idle" };
  }
}

export function isFinished(state: TaskState): boolean {
  return state === "done" || state === "failed" || state === "cancelled";
}

export function builderSession(record: TaskRecord): AgentSession | null {
  const builders = record.sessions.filter((session) => session.role === "builder");
  return builders[builders.length - 1] ?? null;
}

export function steerableSession(record: TaskRecord): AgentSession | null {
  const builders = record.sessions.filter(
    (session) => session.role === "builder" && session.state !== "closed",
  );
  return builders[builders.length - 1] ?? null;
}

export function openCards(record: TaskRecord): Card[] {
  return record.cards.filter((card) => card.resolvedAtMs == null);
}

export function latestReport(record: TaskRecord): { text: string; atMs: number } | null {
  for (let index = record.events.length - 1; index >= 0; index -= 1) {
    const event = record.events[index];
    if (event.kind.type === "statusReported") {
      return { text: event.kind.reason, atMs: event.atMs };
    }
  }
  return null;
}

export interface LinkedTask {
  id: string;
  key: string;
  finished: boolean;
}

export type SavedWork = { unfinished: boolean | null };

export function savedWork(record: TaskRecord): SavedWork | null {
  if (record.task.state !== "done") {
    return null;
  }
  for (let index = record.events.length - 1; index >= 0; index -= 1) {
    const kind = record.events[index].kind;
    if (kind.type === "localDiscarded") {
      return { unfinished: kind.savedHead == null ? null : kind.savedHead !== kind.head };
    }
  }
  return null;
}

export function savedStart(record: TaskRecord): { fromTaskId: string; base: string; unfinished: boolean } | null {
  for (const { kind } of record.events) {
    if (kind.type === "startedAgain") {
      const { fromTaskId, base, head, start } = kind.saved;
      return { fromTaskId, base, unfinished: head !== start };
    }
  }
  return null;
}

export function canMove(record: TaskRecord): boolean {
  return !isFinished(record.task.state) && builderSession(record) !== null;
}

export function movedAway(record: TaskRecord): { repo: string; keptRef: string; computer?: string | null } | null {
  for (const { kind } of record.events) {
    if (kind.type === "movedAway") {
      return kind;
    }
  }
  return null;
}

export function movedHere(record: TaskRecord): MovedHere | null {
  for (const { kind } of record.events) {
    if (kind.type === "movedHere") {
      return kind.moved;
    }
  }
  return null;
}

export function cardState(card: Card): string {
  if (card.shape.kind === "decision") {
    if (card.shape.expiredAtMs != null) {
      return "expired";
    }
    if (card.shape.answer != null) {
      const answer = card.shape.answer;
      const option = card.shape.options.find((choice) => choice.id === answer);
      return `answered: ${option?.label ?? answer}`;
    }
    return "open";
  }
  return card.resolvedAtMs == null ? "open" : "seen";
}

export type TranscriptLine =
  | { kind: "brief"; key: string; atMs: number; text: string }
  | { kind: "steer"; key: string; atMs: number; text: string }
  | { kind: "said"; key: string; atMs: number; text: string }
  | { kind: "status"; key: string; atMs: number; state: TaskState; text: string }
  | { kind: "card"; key: string; atMs: number; cardId: string; card: Card | null }
  | { kind: "stopped"; key: string; atMs: number; text: string };

export function transcript(record: TaskRecord): TranscriptLine[] {
  const builders = new Set(
    record.sessions.filter((session) => session.role === "builder").map((session) => session.id),
  );
  const cards = new Map(record.cards.map((card) => [card.id, card]));
  const briefed = new Set<string>();
  const lines: TranscriptLine[] = [];
  for (const message of record.messages) {
    const key = message.id;
    const atMs = message.createdAtMs;
    const body = message.body;
    if (message.recipient.type === "crewSession") {
      const sessionId = message.recipient.sessionId;
      if (!builders.has(sessionId) || body.type !== "userText") {
        continue;
      }
      if (briefed.has(sessionId)) {
        lines.push({ kind: "steer", key, atMs, text: body.text });
      } else {
        briefed.add(sessionId);
        lines.push({ kind: "brief", key, atMs, text: body.text });
      }
      continue;
    }
    switch (body.type) {
      case "crewReport":
        if (builders.has(body.sessionId)) {
          lines.push({ kind: "said", key, atMs, text: body.report });
        }
        break;
      case "statusReported":
        if (builders.has(body.sessionId)) {
          lines.push({ kind: "status", key, atMs, state: body.state, text: body.reason });
        }
        break;
      case "cardPosted":
      case "permissionRequested":
        if (builders.has(body.sessionId)) {
          lines.push({ kind: "card", key, atMs, cardId: body.cardId, card: cards.get(body.cardId) ?? null });
        }
        break;
      case "sessionDied":
        if (builders.has(body.sessionId)) {
          lines.push({ kind: "stopped", key, atMs, text: body.reason });
        }
        break;
      default:
        break;
    }
  }
  return lines;
}

export function workerLine(record: TaskRecord): string {
  const session = builderSession(record);
  const state = record.task.state;
  if (state === "done") {
    return "Finished";
  }
  if (state === "failed") {
    return "Ended without finishing";
  }
  if (state === "cancelled") {
    return "Cancelled";
  }
  const newest = record.events
    .filter((event) => event.kind.type === "stateChanged" || event.kind.type === "sessionStateChanged")
    .at(-1);
  if (newest && isHeldBack(newest)) {
    return eventWords(newest);
  }
  if (!session) {
    return "No worker has started on this task";
  }
  if (session.state === "dead") {
    return "The worker stopped; it can be recovered";
  }
  if (session.state === "closed") {
    return "The worker has left";
  }
  if (state === "waiting") {
    return "Waiting on you";
  }
  if (state === "queued") {
    return "In line";
  }
  return "Working";
}

export type LaneId = "running" | "waiting" | "queued" | "review" | "combinedReview" | "unrecorded";

export interface Lane {
  id: LaneId;
  label: string;
  segments: { startMs: number; endMs: number }[];
  totalMs: number;
}

export interface Timeline {
  startMs: number;
  endMs: number;
  open: boolean;
  lanes: Lane[];
  recorded: boolean;
}

const LANE_LABELS: Record<LaneId, string> = {
  running: "Working",
  waiting: "Waiting on you",
  queued: "In line",
  review: "In review",
  combinedReview: "Combined review",
  unrecorded: "Not recorded",
};

export function timeline(record: TaskRecord, now: number): Timeline {
  const task = record.task;
  const created = record.events.find((event) => event.kind.type === "created");
  const startMs = created?.atMs ?? task.createdAtMs;
  const segments: Record<LaneId, { startMs: number; endMs: number }[]> = {
    running: [],
    waiting: [],
    queued: [],
    review: [],
    combinedReview: [],
    unrecorded: [],
  };
  let state: TaskState = "queued";
  let since = startMs;
  let changes = 0;
  let reviewSince: number | null = null;
  let combined: { sessionId: string; startMs: number } | null = null;
  let endMs: number | null = null;
  const close = (at: number) => {
    if (state === "running" || state === "waiting" || state === "queued") {
      if (at > since) {
        segments[state].push({ startMs: since, endMs: at });
      }
    }
  };
  for (const event of record.events) {
    const kind = event.kind;
    if (kind.type === "stateChanged") {
      changes += 1;
      close(event.atMs);
      state = kind.to;
      since = event.atMs;
      if (isFinished(kind.to)) {
        endMs = event.atMs;
      }
    } else if (event.combinedReview && kind.type === "reviewRequested") {
      combined = { sessionId: kind.sessionId, startMs: event.atMs };
    } else if (
      combined !== null &&
      (kind.type === "reviewed" || (kind.type === "sessionStateChanged" && kind.to !== "active")) &&
      kind.sessionId === combined.sessionId
    ) {
      segments.combinedReview.push({ startMs: combined.startMs, endMs: event.atMs });
      combined = null;
    } else if (kind.type === "reviewRequested") {
      reviewSince ??= event.atMs;
    } else if (kind.type === "reviewed" && reviewSince !== null) {
      segments.review.push({ startMs: reviewSince, endMs: event.atMs });
      reviewSince = null;
    }
  }
  const open = !isFinished(task.state);
  const lastMs = endMs ?? (open ? Math.max(now, since) : Math.max(task.updatedAtMs, since));
  if (state === task.state) {
    close(lastMs);
  } else if (lastMs > since) {
    segments.unrecorded.push({ startMs: since, endMs: lastMs });
  }
  if (reviewSince !== null && lastMs > reviewSince) {
    segments.review.push({ startMs: reviewSince, endMs: lastMs });
  }
  if (combined !== null && lastMs > combined.startMs) {
    segments.combinedReview.push({ startMs: combined.startMs, endMs: lastMs });
  }
  const order: LaneId[] = ["running", "waiting", "queued", "review", "combinedReview", "unrecorded"];
  const lanes = order
    .filter((id) => (id !== "unrecorded" && id !== "combinedReview") || segments[id].length > 0)
    .map((id) => ({
      id,
      label: LANE_LABELS[id],
      segments: segments[id],
      totalMs: segments[id].reduce((sum, segment) => sum + (segment.endMs - segment.startMs), 0),
    }));
  return {
    startMs,
    endMs: lastMs,
    open,
    lanes,
    recorded: created !== undefined || changes > 0,
  };
}

export function formatSpan(ms: number): string {
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) {
    return ms > 0 ? "<1m" : "0m";
  }
  if (minutes < 60) {
    return `${minutes}m`;
  }
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  if (hours < 24) {
    return `${hours}h ${String(rest).padStart(2, "0")}m`;
  }
  const days = Math.floor(hours / 24);
  return `${days}d ${hours % 24}h`;
}

export function clockTime(ms: number): string {
  const date = new Date(ms);
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
}

export function dateTime(ms: number): string {
  const date = new Date(ms);
  const day = `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(2, "0")}`;
  return `${day} ${clockTime(ms)}`;
}

export type TaskRequest = "done" | "cancel";

export function taskRequest(request: TaskRequest, task: TaskSummary, key: string): string {
  const named = `task ${key} "${task.title}" (${task.id})`;
  return request === "done"
    ? `Please settle ${named} as done.`
    : `Please cancel ${named}; I no longer need it.`;
}

export function taskRequestReceipt(request: TaskRequest, key: string): string {
  return request === "done"
    ? `Asked the assistant to settle ${key} as done.`
    : `Asked the assistant to cancel ${key}.`;
}
