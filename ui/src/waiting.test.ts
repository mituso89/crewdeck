import { describe, expect, it } from "vitest";

import type { Card, Task } from "@contract";

import { withOpenDecisions } from "./waiting";

function task(state: Task["state"], id = "t1"): Task {
  return {
    id,
    projectId: "p",
    title: "t",
    brief: "",
    state,
    number: 1,
    createdAtMs: 1,
    updatedAtMs: 1,
  };
}

function card(overrides: Partial<Card> & { shape?: Card["shape"] } = {}): Card {
  return {
    id: "c1",
    taskId: "t1",
    title: "c",
    bodyHtml: "",
    postedBy: "crewmate",
    createdAtMs: 1,
    shape: {
      kind: "decision",
      options: [],
      answer: null,
      expiredAtMs: null,
    },
    ...overrides,
  };
}

const openDecision = card();

describe("withOpenDecisions", () => {
  it("marks a running task with an open decision as waiting", () => {
    expect(withOpenDecisions([task("running")], [openDecision])[0].state).toBe("waiting");
  });

  it("marks a queued task with an open decision as waiting", () => {
    expect(withOpenDecisions([task("queued")], [openDecision])[0].state).toBe("waiting");
  });

  it("leaves a running task with only a note open alone", () => {
    const note = card({ shape: { kind: "note" } });
    expect(withOpenDecisions([task("running")], [note])[0].state).toBe("running");
  });

  it("leaves a running task alone when its decision is answered or expired", () => {
    const answered = card({
      shape: { kind: "decision", options: [], answer: "yes", expiredAtMs: null },
    });
    const expired = card({
      shape: { kind: "decision", options: [], answer: null, expiredAtMs: 5 },
    });
    expect(withOpenDecisions([task("running")], [answered])[0].state).toBe("running");
    expect(withOpenDecisions([task("running")], [expired])[0].state).toBe("running");
  });

  it("never touches terminal or waiting states", () => {
    expect(withOpenDecisions([task("done")], [openDecision])[0].state).toBe("done");
    expect(withOpenDecisions([task("failed")], [openDecision])[0].state).toBe("failed");
    expect(withOpenDecisions([task("cancelled")], [openDecision])[0].state).toBe("cancelled");
    expect(withOpenDecisions([task("waiting")], [openDecision])[0].state).toBe("waiting");
  });

  it("does not affect a task the card is not on", () => {
    const elsewhere = card({ taskId: "other" });
    expect(withOpenDecisions([task("running")], [elsewhere])[0].state).toBe("running");
  });

  it("returns the task to running once the card leaves the open cards", () => {
    const tasks = [task("running")];
    expect(withOpenDecisions(tasks, [openDecision])[0].state).toBe("waiting");
    expect(withOpenDecisions(tasks, [])[0].state).toBe("running");
  });

  it("keeps untouched tasks identical objects", () => {
    const tasks = [task("done")];
    expect(withOpenDecisions(tasks, [openDecision])[0]).toBe(tasks[0]);
    expect(withOpenDecisions(tasks, [])).toBe(tasks);
  });
});
