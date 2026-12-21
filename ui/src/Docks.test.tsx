// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it } from "vitest";

import type { TaskEvent } from "@contract";

import { ActivityDock } from "./Docks";

let root: Root | null = null;

function renderCollapsedDock() {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const event: TaskEvent = {
    seq: 1,
    taskId: "task",
    atMs: 1_000,
    kind: {
      type: "statusReported",
      sessionId: "session",
      state: "running",
      reason: "Writing failing test for helper behavior before making the small demo change and checking the command output carefully",
    },
  };
  root = createRoot(container);
  act(() => {
    root?.render(
      <ActivityDock
        activity={[event]}
        keyOfTask={() => "DE-1"}
        expanded={false}
        onToggle={() => {}}
        now={1_500}
      />,
    );
  });
  return { container };
}

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
});

describe("ActivityDock collapsed rows", () => {
  it("keeps the age visible as a separate element beside the shrinking title", () => {
    const { container } = renderCollapsedDock();
    const title = container.querySelector<HTMLElement>(".dock-line .title");
    const age = container.querySelector<HTMLElement>(".dock-line .age");
    expect(title).not.toBeNull();
    expect(age, "the collapsed row exposes its age as a separate element").not.toBeNull();
    expect(title?.nextElementSibling).toBe(age);
    expect(age?.textContent).toBe("now");
  });
});
