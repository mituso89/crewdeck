import { describe, expect, it } from "vitest";

import type { Task } from "@contract";

import { countTasksByState } from "./counts";

function task(state: Task["state"]): Task {
  return {
    id: "01960000-0000-7000-8000-000000000010",
    projectId: "01960000-0000-7000-8000-000000000001",
    title: "t",
    brief: "",
    state,
    number: 1,
    createdAtMs: 1,
    updatedAtMs: 1,
  };
}

describe("countTasksByState", () => {
  it("counts each state and leaves missing states absent", () => {
    const counts = countTasksByState([
      task("running"),
      task("running"),
      task("waiting"),
      task("done"),
    ]);
    expect(counts).toEqual({ running: 2, waiting: 1, done: 1 });
    expect(counts.queued).toBeUndefined();
  });

  it("returns an empty object for no tasks", () => {
    expect(countTasksByState([])).toEqual({});
  });
});
