import { describe, expect, it } from "vitest";

import type { Task } from "@contract";

import { boardColumns } from "./TaskBoard";

function task(state: Task["state"], number: number, updatedAtMs = 1): Task {
  return {
    id: `${state}-${number}`,
    projectId: "p",
    title: "t",
    brief: "",
    state,
    number,
    createdAtMs: 1,
    updatedAtMs,
  };
}

describe("boardColumns", () => {
  it("splits tasks into waiting, queued, working and done", () => {
    const columns = boardColumns([
      task("running", 3),
      task("waiting", 2),
      task("queued", 5),
      task("done", 1, 10),
      task("failed", 4, 20),
      task("cancelled", 6, 5),
    ]);
    expect(columns.waiting.map((task) => task.number)).toEqual([2]);
    expect(columns.working.map((task) => task.number)).toEqual([3]);
    expect(columns.queued.map((task) => task.number)).toEqual([5]);
    expect(columns.done.map((task) => task.number)).toEqual([4, 1, 6]);
  });

  it("is empty for an empty board", () => {
    const columns = boardColumns([]);
    expect(columns.waiting).toEqual([]);
    expect(columns.queued).toEqual([]);
    expect(columns.working).toEqual([]);
    expect(columns.done).toEqual([]);
  });
});
