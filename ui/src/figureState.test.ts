import { describe, expect, it } from "vitest";

import type { Task } from "@contract";

import { figureState, workerDots } from "./figureState";

function task(state: Task["state"]): Task {
  return {
    id: `id-${state}-${Math.random()}`,
    projectId: "p",
    title: "t",
    brief: "",
    state,
    number: 1,
    createdAtMs: 1,
    updatedAtMs: 1,
  };
}

describe("figureState", () => {
  it("is typing whenever typing, even with work running", () => {
    expect(figureState([task("running")], true)).toBe("typing");
  });

  it("is working with running or waiting tasks", () => {
    expect(figureState([task("running")], false)).toBe("working");
    expect(figureState([task("waiting")], false)).toBe("working");
  });

  it("is idle otherwise", () => {
    expect(figureState([task("queued"), task("done")], false)).toBe("idle");
    expect(figureState([], false)).toBe("idle");
  });
});

describe("workerDots", () => {
  it("spaces dots evenly and sizes by state", () => {
    const dots = workerDots([task("running"), task("waiting"), task("queued")]);
    expect(dots).toHaveLength(3);
    expect(dots[0].angle).toBe(0);
    expect(dots[1].angle).toBeCloseTo((Math.PI * 2) / 3);
    expect(dots[2].radius).toBe(3.5);
    expect(dots[0].radius).toBe(4.5);
  });

  it("keeps the task each dot stands for", () => {
    const running = task("running");
    const queued = task("queued");
    expect(workerDots([running, queued]).map((dot) => dot.taskId)).toEqual([running.id, queued.id]);
  });

  it("drops done tasks and caps at eight", () => {
    const many = Array.from({ length: 12 }, () => task("running"));
    many.push(task("done"));
    expect(workerDots(many)).toHaveLength(8);
  });

  it("is empty with no active tasks", () => {
    expect(workerDots([task("done")])).toEqual([]);
  });
});
