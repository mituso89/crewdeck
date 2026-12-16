import { describe, expect, it } from "vitest";

import type { Task } from "@contract";

import { groupTasks } from "./groups";

function task(state: Task["state"], number: number): Task {
  return {
    id: `${state}-${number}`,
    projectId: "p",
    title: "t",
    brief: "",
    state,
    number,
    createdAtMs: 1,
    updatedAtMs: 1,
  };
}

describe("groupTasks", () => {
  it("groups by state ordered by number and drops the rest", () => {
    const groups = groupTasks([
      task("running", 3),
      task("waiting", 2),
      task("queued", 5),
      task("done", 1),
      task("running", 1),
    ]);
    expect(groups.waiting.map((task) => task.number)).toEqual([2]);
    expect(groups.working.map((task) => task.number)).toEqual([1, 3]);
    expect(groups.queued.map((task) => task.number)).toEqual([5]);
  });
});
