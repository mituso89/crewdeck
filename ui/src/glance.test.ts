import { describe, expect, it } from "vitest";

import type { AgentSession, Task, TaskEvent, TaskRecord } from "@contract";

import { glanceLatest, glanceWorker, placeGlance } from "./glance";

const task: Task = {
  id: "t1",
  projectId: "p1",
  title: "Fix sync",
  brief: "",
  state: "running",
  number: 3,
  createdAtMs: 0,
  updatedAtMs: 0,
};

const session: AgentSession = {
  id: "s1",
  taskId: "t1",
  agent: "claude",
  model: "sonnet",
  acpSessionId: "acp",
  state: "active",
  role: "builder",
      workerLocation: "local",
  createdAtMs: 0,
};

function event(seq: number, kind: TaskEvent["kind"], taskId = "t1"): TaskEvent {
  return { seq, taskId, atMs: seq * 1000, kind };
}

function record(events: TaskEvent[], sessions: AgentSession[] = [session], state = task.state): TaskRecord {
  return { task: { ...task, state }, cards: [], events, sessions, messages: [], startedAgainAs: [] };
}

describe("glanceLatest", () => {
  it("prefers the worker's report since the last state change", () => {
    const events = [
      event(1, { type: "stateChanged", from: "queued", to: "running" }),
      event(2, { type: "statusReported", sessionId: "s1", state: "running", reason: "Writing tests" }),
      event(3, { type: "cardEmitted", cardId: "c1" }),
    ];
    expect(glanceLatest(task, record(events), [])).toEqual({ text: "Writing tests", atMs: 2000 });
  });

  it("ignores a report older than the last state change", () => {
    const waiting = { ...task, state: "waiting" as const };
    const events = [
      event(1, { type: "statusReported", sessionId: "s1", state: "running", reason: "Writing tests" }),
      event(2, { type: "stateChanged", from: "running", to: "waiting" }),
    ];
    expect(glanceLatest(waiting, record(events, [session], "waiting"), [])).toEqual({
      text: "Waiting on you",
      atMs: null,
    });
  });

  it("falls back to the newest activity for the task before the record loads", () => {
    const activity = [
      event(1, { type: "created", title: "Fix sync" }),
      event(2, { type: "stateChanged", from: "queued", to: "running" }),
      event(3, { type: "created", title: "Other" }, "t2"),
    ];
    expect(glanceLatest(task, null, activity)).toEqual({ text: "Started", atMs: 2000 });
    expect(glanceLatest({ ...task, id: "t9" }, null, activity)).toBeNull();
  });

  it("does not use another task's record", () => {
    const other = { ...record([]), task: { ...task, id: "t2" } };
    expect(glanceLatest(task, other, [])).toBeNull();
  });
});

describe("glanceWorker", () => {
  it("names the builder's agent and model", () => {
    const reviewer: AgentSession = { ...session, id: "s2", role: "reviewer", model: "opus" };
    expect(glanceWorker(record([], [session, reviewer]))).toBe("claude · sonnet");
    const reported: AgentSession = { ...session, usedModel: "claude-sonnet-5-5" };
    expect(glanceWorker(record([], [reported]))).toBe("claude · claude-sonnet-5-5");
    expect(glanceWorker(record([], [reviewer]))).toBeNull();
    expect(glanceWorker(null)).toBeNull();
  });
});

describe("placeGlance", () => {
  const view = { width: 1000, height: 800 };
  const size = { width: 200, height: 100 };

  it("puts a row summary toward the middle, beside the row", () => {
    const row = { left: 760, top: 500, width: 220, height: 20 };
    expect(placeGlance(row, size, view, "row")).toEqual({ left: 548, top: 460 });
  });

  it("puts a worker summary away from the middle", () => {
    const right = { left: 600, top: 300, width: 20, height: 20 };
    expect(placeGlance(right, size, view, "worker")).toEqual({ left: 632, top: 260 });
    const left = { left: 380, top: 300, width: 20, height: 20 };
    expect(placeGlance(left, size, view, "worker")).toEqual({ left: 168, top: 260 });
  });

  it("stays inside the window", () => {
    const low = { left: 900, top: 790, width: 20, height: 10 };
    expect(placeGlance(low, size, view, "worker")).toEqual({ left: 792, top: 692 });
    const tiny = placeGlance(low, size, { width: 100, height: 50 }, "row");
    expect(tiny).toEqual({ left: 8, top: 8 });
  });
});
