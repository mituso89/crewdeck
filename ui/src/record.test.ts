import { describe, expect, it } from "vitest";

import type { AgentSession, Card, InboxMessage, Task, TaskEvent, TaskRecord, TaskState } from "@contract";

import {
  cardState,
  formatSpan,
  latestReport,
  recordStatus,
  steerableSession,
  taskRequest,
  taskRequestReceipt,
  timeline,
  transcript,
  workerLine,
} from "./record";

const MIN = 60_000;

function task(state: TaskState, extra: Partial<Task> = {}): Task {
  return {
    id: "task-1",
    projectId: "p",
    title: "Fix sync",
    brief: "Make sync survive sleep",
    state,
    number: 3,
    createdAtMs: 0,
    updatedAtMs: 0,
    ...extra,
  };
}

function session(id: string, extra: Partial<AgentSession> = {}): AgentSession {
  return {
    id,
    taskId: "task-1",
    agent: "devin",
    model: "swe",
    acpSessionId: `acp-${id}`,
    state: "active",
    role: "builder",
    workerLocation: "local",
    createdAtMs: 0,
    ...extra,
  };
}

function card(id: string, extra: Partial<Card> = {}): Card {
  return {
    id,
    taskId: "task-1",
    title: `Card ${id}`,
    bodyHtml: "<p>x</p>",
    shape: { kind: "note" },
    purpose: "note",
    createdAtMs: 0,
    ...extra,
  };
}

let seq = 0;

function event(atMs: number, kind: TaskEvent["kind"]): TaskEvent {
  seq += 1;
  return { seq, taskId: "task-1", atMs, kind };
}

function changed(atMs: number, from: TaskState, to: TaskState): TaskEvent {
  return event(atMs, { type: "stateChanged", from, to });
}

function message(
  atMs: number,
  body: InboxMessage["body"],
  recipient: InboxMessage["recipient"] = { type: "assistant" },
): InboxMessage {
  seq += 1;
  return { id: `m${seq}`, seq, recipient, body, createdAtMs: atMs, deliveryAttempts: 0 };
}

function record(extra: Partial<TaskRecord>): TaskRecord {
  return { task: task("running"), cards: [], events: [], sessions: [], messages: [], startedAgainAs: [], ...extra };
}

describe("recordStatus", () => {
  it("names every task state", () => {
    expect(recordStatus("waiting")).toEqual({ label: "WAITING ON YOU", tone: "hot" });
    expect(recordStatus("waiting", true)).toEqual({ label: "WITH THE TESTER", tone: "hot" });
    expect(recordStatus("running", true).label).toBe("WORKING");
    expect(recordStatus("running").label).toBe("WORKING");
    expect(recordStatus("queued").label).toBe("QUEUED");
    expect(recordStatus("done").label).toBe("DONE");
    expect(recordStatus("failed").tone).toBe("danger");
    expect(recordStatus("cancelled").label).toBe("CANCELLED");
  });
});

describe("timeline", () => {
  it("splits recorded state changes into lanes with totals", () => {
    const view = timeline(
      record({
        task: task("done"),
        events: [
          event(0, { type: "created", title: "Fix sync" }),
          changed(5 * MIN, "queued", "running"),
          changed(20 * MIN, "running", "waiting"),
          changed(30 * MIN, "waiting", "running"),
          changed(40 * MIN, "running", "done"),
        ],
      }),
      90 * MIN,
    );
    expect(view.recorded).toBe(true);
    expect(view.open).toBe(false);
    expect(view.startMs).toBe(0);
    expect(view.endMs).toBe(40 * MIN);
    const totals = Object.fromEntries(view.lanes.map((lane) => [lane.id, lane.totalMs]));
    expect(totals).toEqual({ running: 25 * MIN, waiting: 10 * MIN, queued: 5 * MIN, review: 0 });
    expect(view.lanes.find((lane) => lane.id === "running")?.segments).toEqual([
      { startMs: 5 * MIN, endMs: 20 * MIN },
      { startMs: 30 * MIN, endMs: 40 * MIN },
    ]);
  });

  it("runs an open task up to now and tracks review time", () => {
    const view = timeline(
      record({
        task: task("running"),
        events: [
          event(0, { type: "created", title: "Fix sync" }),
          changed(0, "queued", "running"),
          event(10 * MIN, {
            type: "reviewRequested",
            sessionId: "s",
            request: { reviewerModel: "m", builderModel: "b", head: "h", base: "main" },
          }),
        ],
      }),
      30 * MIN,
    );
    expect(view.open).toBe(true);
    expect(view.endMs).toBe(30 * MIN);
    const review = view.lanes.find((lane) => lane.id === "review");
    expect(review?.totalMs).toBe(20 * MIN);
    expect(view.lanes.find((lane) => lane.id === "running")?.totalMs).toBe(30 * MIN);
  });

  it("keeps the combined review of several tasks out of the task's own review time", () => {
    const requested = (atMs: number, sessionId: string) =>
      event(atMs, {
        type: "reviewRequested",
        sessionId,
        request: { reviewerModel: "m", builderModel: "b", head: "h", base: "main" },
      });
    const reviewed = (atMs: number, sessionId: string) =>
      event(atMs, {
        type: "reviewed",
        sessionId,
        review: { head: "h", verdict: "looksGood", reviewerModel: "m", summary: "fine", findings: [] },
      });
    const together = (of: TaskEvent): TaskEvent => ({ ...of, combinedReview: true });
    const view = timeline(
      record({
        task: task("waiting"),
        events: [
          event(0, { type: "created", title: "Fix sync" }),
          changed(0, "queued", "running"),
          requested(5 * MIN, "own"),
          reviewed(10 * MIN, "own"),
          changed(10 * MIN, "running", "waiting"),
          together(requested(12 * MIN, "stopped")),
          event(14 * MIN, { type: "sessionStateChanged", sessionId: "stopped", from: "active", to: "closed" }),
          together(requested(20 * MIN, "combined")),
          together(reviewed(26 * MIN, "combined")),
        ],
      }),
      60 * MIN,
    );
    expect(view.lanes.find((lane) => lane.id === "review")?.segments).toEqual([
      { startMs: 5 * MIN, endMs: 10 * MIN },
    ]);
    const combined = view.lanes.find((lane) => lane.id === "combinedReview");
    expect(combined?.label).toBe("Combined review");
    expect(combined?.segments).toEqual([
      { startMs: 12 * MIN, endMs: 14 * MIN },
      { startMs: 20 * MIN, endMs: 26 * MIN },
    ]);
  });

  it("marks time after the last change as not recorded when the state disagrees", () => {
    const view = timeline(
      record({
        task: task("waiting"),
        events: [event(0, { type: "created", title: "Fix sync" }), changed(5 * MIN, "queued", "running")],
      }),
      15 * MIN,
    );
    const unrecorded = view.lanes.find((lane) => lane.id === "unrecorded");
    expect(unrecorded?.totalMs).toBe(10 * MIN);
    expect(view.lanes.find((lane) => lane.id === "running")?.totalMs).toBe(0);
  });

  it("is honest when nothing was recorded", () => {
    expect(timeline(record({ task: task("queued") }), 10 * MIN).recorded).toBe(false);
  });
});

describe("transcript", () => {
  it("turns the builder's messages into lines and skips other sessions", () => {
    const builder = session("b");
    const reviewer = session("r", { role: "reviewer" });
    const posted = card("c1", { title: "Pick a store" });
    const lines = transcript(
      record({
        sessions: [builder, reviewer],
        cards: [posted],
        messages: [
          message(1, { type: "userText", text: "the brief" }, { type: "crewSession", sessionId: "b" }),
          message(2, { type: "crewReport", sessionId: "b", report: "looked around" }),
          message(3, { type: "cardPosted", sessionId: "b", cardId: "c1" }),
          message(4, { type: "statusReported", sessionId: "b", state: "waiting", reason: "need input" }),
          message(5, { type: "userText", text: "use sqlite" }, { type: "crewSession", sessionId: "b" }),
          message(6, { type: "crewReport", sessionId: "r", report: "review notes" }),
          message(7, { type: "sessionDied", sessionId: "b", reason: "crashed" }),
        ],
      }),
    );
    expect(lines.map((line) => line.kind)).toEqual(["brief", "said", "card", "status", "steer", "stopped"]);
    expect(lines[2]).toMatchObject({ kind: "card", cardId: "c1", card: posted });
    expect(lines[4]).toMatchObject({ kind: "steer", text: "use sqlite" });
  });
});

describe("worker helpers", () => {
  it("only steers an open builder session", () => {
    expect(steerableSession(record({ sessions: [session("a", { state: "closed" })] }))).toBeNull();
    expect(steerableSession(record({ sessions: [session("a"), session("b", { state: "dead" })] }))?.id).toBe("b");
  });

  it("describes the worker for each situation", () => {
    expect(workerLine(record({}))).toBe("No worker has started on this task");
    expect(workerLine(record({ sessions: [session("a")] }))).toBe("Working");
    expect(workerLine(record({ task: task("waiting"), sessions: [session("a")] }))).toBe("Waiting on you");
    expect(workerLine(record({ sessions: [session("a", { state: "dead" })] }))).toBe(
      "The worker stopped; it can be recovered",
    );
    expect(workerLine(record({ task: task("done"), sessions: [session("a")] }))).toBe("Finished");
  });

  it("says why a held back task waits, also when its worker was stopped or never started", () => {
    const reason = "its crewmate works in the cloud, and laptop was not heard";
    const held = event(2, { type: "stateChanged", from: "running", to: "waiting", reason });
    const stopped = session("a", { state: "dead" });
    const line = `Waiting: ${reason}`;
    expect(workerLine(record({ task: task("waiting"), events: [held] }))).toBe(line);
    expect(workerLine(record({ task: task("waiting"), events: [held], sessions: [stopped] }))).toBe(line);
    const died = event(3, { type: "sessionStateChanged", sessionId: "a", from: "active", to: "dead" });
    expect(workerLine(record({ task: task("waiting"), events: [held, died], sessions: [stopped] }))).toBe(
      "The worker stopped; it can be recovered",
    );
  });

  it("keeps its words for a task that waits for a merge decision", () => {
    const reason = "the work is ready for a merge decision";
    const ready = event(2, { type: "stateChanged", from: "running", to: "waiting", reason });
    const line = (sessions: AgentSession[]) =>
      workerLine(record({ task: task("waiting"), events: [ready], sessions }));
    expect(line([session("a")])).toBe("Waiting on you");
    expect(line([session("a", { state: "closed" })])).toBe("The worker has left");
  });

  it("finds the latest status report", () => {
    expect(latestReport(record({}))).toBeNull();
    const report = latestReport(
      record({
        events: [
          event(1, { type: "statusReported", sessionId: "s", state: "running", reason: "first" }),
          event(2, { type: "statusReported", sessionId: "s", state: "running", reason: "second" }),
        ],
      }),
    );
    expect(report).toEqual({ text: "second", atMs: 2 });
  });

  it("describes card states", () => {
    const options = [{ id: "a", label: "Alpha", recommended: false }];
    expect(cardState(card("1"))).toBe("open");
    expect(cardState(card("1", { resolvedAtMs: 5 }))).toBe("seen");
    expect(cardState(card("1", { shape: { kind: "decision", options, answer: "a" } }))).toBe("answered: Alpha");
    expect(cardState(card("1", { shape: { kind: "decision", options, expiredAtMs: 3 } }))).toBe("expired");
    expect(cardState(card("1", { shape: { kind: "decision", options } }))).toBe("open");
  });
});

describe("formatSpan", () => {
  it("formats short and long spans", () => {
    expect(formatSpan(0)).toBe("0m");
    expect(formatSpan(20_000)).toBe("<1m");
    expect(formatSpan(42 * MIN)).toBe("42m");
    expect(formatSpan(125 * MIN)).toBe("2h 05m");
    expect(formatSpan(26 * 60 * MIN)).toBe("1d 2h");
  });
});

describe("taskRequest", () => {
  it("names the task by key, title and id for the assistant", () => {
    const named = task("running");
    expect(taskRequest("done", named, "CR-3")).toBe('Please settle task CR-3 "Fix sync" (task-1) as done.');
    expect(taskRequest("cancel", named, "CR-3")).toBe('Please cancel task CR-3 "Fix sync" (task-1); I no longer need it.');
    expect(taskRequestReceipt("done", "CR-3")).toBe("Asked the assistant to settle CR-3 as done.");
    expect(taskRequestReceipt("cancel", "CR-3")).toBe("Asked the assistant to cancel CR-3.");
  });
});
