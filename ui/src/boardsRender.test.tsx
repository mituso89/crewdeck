import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { Card, Task } from "@contract";

import { TasksDock } from "./Docks";
import { ExchangeLine } from "./ExchangeLine";
import { TaskBoard } from "./TaskBoard";
import { withOpenDecisions } from "./waiting";

function task(state: Task["state"], number: number, title = `Task ${number}`, updatedAtMs = number): Task {
  return {
    id: `${state}-${number}`,
    projectId: "p",
    title,
    brief: "",
    state,
    number,
    createdAtMs: 1,
    updatedAtMs,
  };
}

const keyOf = (task: Task) => `CR-${task.number}`;

const fleet = [
  task("waiting", 2),
  task("running", 1),
  task("queued", 5),
  task("queued", 6),
  task("queued", 7),
  task("done", 3),
  task("failed", 4),
];

describe("TasksDock", () => {
  it("renders group labels with live counts and the folded done group", () => {
    const html = renderToStaticMarkup(
      <TasksDock tasks={fleet} keyOf={keyOf} expanded={true} onToggle={() => {}} />,
    );
    expect(html).toContain("WAITING ON YOU · 1");
    expect(html).toContain("WORKING · 1");
    expect(html).toContain("QUEUED · 3");
    expect(html).toContain("DONE · 2");
    expect(html).not.toContain("CR-3");
    expect(html).not.toContain("CR-4");
    expect(html).toContain("CR-2");
  });

  it("hides empty groups", () => {
    const html = renderToStaticMarkup(
      <TasksDock tasks={[task("running", 1)]} keyOf={keyOf} expanded={true} onToggle={() => {}} />,
    );
    expect(html).not.toContain("WAITING ON YOU");
    expect(html).not.toContain("QUEUED");
    expect(html).not.toContain("DONE");
    expect(html).toContain("WORKING · 1");
  });

  it("shows a faint empty row when there are no tasks", () => {
    const html = renderToStaticMarkup(
      <TasksDock tasks={[]} keyOf={keyOf} expanded={true} onToggle={() => {}} />,
    );
    expect(html).toContain("No tasks yet");
  });
});

describe("TaskBoard", () => {
  it("renders the waiting strip and the three columns with counts", () => {
    const html = renderToStaticMarkup(
      <TaskBoard tasks={fleet} keyOf={keyOf} onClose={() => {}} />,
    );
    expect(html).toContain("Task board");
    expect(html).toContain("Waiting on you");
    expect(html).toContain("CR-2");
    expect(html).toContain("Queued");
    expect(html).toContain("Working");
    expect(html).toContain("Done");
    expect(html).toContain(">3</span>");
    expect(html).toContain(">failed</span>");
    expect(html).not.toContain(">cancelled</span>");
  });

  it("renders cancelled faintly for cancelled done tasks", () => {
    const html = renderToStaticMarkup(
      <TaskBoard tasks={[task("cancelled", 8)]} keyOf={keyOf} onClose={() => {}} />,
    );
    expect(html).toContain(">cancelled</span>");
  });

  it("shows the empty message without tasks", () => {
    const html = renderToStaticMarkup(<TaskBoard tasks={[]} keyOf={keyOf} onClose={() => {}} />);
    expect(html).toContain("No tasks yet.");
    expect(html).not.toContain("Queued");
  });
});

describe("ExchangeLine", () => {
  it("renders the sent words as a bubble and the reply below", () => {
    const html = renderToStaticMarkup(
      <ExchangeLine text="please fix the build" reply="The crew has it under way." />,
    );
    expect(html).toContain("exchange-bubble");
    expect(html).toContain("please fix the build");
    expect(html).toContain("The crew has it under way.");
  });

  it("renders no reply line without a reply", () => {
    const html = renderToStaticMarkup(<ExchangeLine text="hi" reply={null} />);
    expect(html).not.toContain("exchange-reply-text");
  });
});

function openDecision(taskId: string): Card {
  return {
    id: `card-${taskId}`,
    taskId,
    title: "Ship it?",
    bodyHtml: "",
    postedBy: "crewmate",
    createdAtMs: 1,
    shape: { kind: "decision", options: [], answer: null, expiredAtMs: null },
  };
}

describe("withOpenDecisions in the docks and board", () => {
  const running = task("running", 1);
  const shown = withOpenDecisions([running], [openDecision(running.id)]);

  it("renders a running task with an open decision under WAITING ON YOU in the dock", () => {
    const html = renderToStaticMarkup(
      <TasksDock tasks={shown} keyOf={keyOf} expanded={true} onToggle={() => {}} />,
    );
    expect(html).toContain("WAITING ON YOU · 1");
    expect(html).not.toContain("WORKING · 1");
  });

  it("renders it in the board waiting strip", () => {
    const html = renderToStaticMarkup(
      <TaskBoard tasks={shown} keyOf={keyOf} onClose={() => {}} />,
    );
    expect(html).toContain("Waiting on you");
    expect(html).toContain("CR-1");
  });
});
