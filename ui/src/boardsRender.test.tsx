import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import type { TaskSummary, TaskEvent } from "@contract";

import { ActivityDock, TasksDock } from "./Docks";
import { ExchangeLine } from "./ExchangeLine";
import { TaskBoard } from "./TaskBoard";

function task(state: TaskSummary["state"], number: number, title = `Task ${number}`, updatedAtMs = number): TaskSummary {
  return {
    id: `${state}-${number}`,
    projectId: "p",
    title,
    state,
    number,
    createdAtMs: 1,
    updatedAtMs,
  };
}

const keyOf = (task: TaskSummary) => `CR-${task.number}`;

const noGlance = () => ({
  onPointerEnter: () => {},
  onPointerLeave: () => {},
  onPointerDown: () => {},
  onFocus: () => {},
  onBlur: () => {},
});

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
      <TasksDock tasks={fleet} waiting={2} keyOf={keyOf} expanded={true} onToggle={() => {}} onOpen={() => {}} glance={noGlance} now={0} />,
    );
    expect(html).toContain("WAITING ON YOU<");
    expect(html).toContain("2 waiting");
    expect(html).toContain("WORKING · 1");
    expect(html).toContain("QUEUED · 3");
    expect(html).toContain("DONE · 2");
    expect(html).not.toContain("CR-3");
    expect(html).not.toContain("CR-4");
    expect(html).toContain("CR-2");
  });

  it("hides empty groups", () => {
    const html = renderToStaticMarkup(
      <TasksDock tasks={[task("running", 1)]} waiting={2} keyOf={keyOf} expanded={true} onToggle={() => {}} onOpen={() => {}} glance={noGlance} now={0} />,
    );
    expect(html).not.toContain("WAITING ON YOU");
    expect(html).not.toContain("QUEUED");
    expect(html).not.toContain("DONE");
    expect(html).toContain("WORKING · 1");
  });

  it("shows a faint empty row when there are no tasks", () => {
    const html = renderToStaticMarkup(
      <TasksDock tasks={[]} waiting={2} keyOf={keyOf} expanded={true} onToggle={() => {}} onOpen={() => {}} glance={noGlance} now={0} />,
    );
    expect(html).toContain("No tasks yet");
  });
});

describe("TaskBoard", () => {
  it("renders the waiting group and the three columns with counts", () => {
    const html = renderToStaticMarkup(
      <TaskBoard tasks={fleet} keyOf={keyOf} projectNameOf={() => "crewdeck"} isWithTester={(task) => task.id === "tested"} now={0} onClose={() => {}} onMoved={() => {}} onOpen={() => {}} />,
    );
    expect(html).toContain(">Task board</span>");
    expect(html).toContain("Waiting on you<");
    expect(html).toContain("CR-2");
    expect(html).toContain("Queued · 3");
    expect(html).toContain("Working · 1");
    expect(html).toContain("Done · 2");
    expect(html).toContain(">failed</span>");
    expect(html).not.toContain(">cancelled</span>");
  });

  it("renders cancelled faintly for cancelled done tasks", () => {
    const html = renderToStaticMarkup(
      <TaskBoard tasks={[task("cancelled", 8)]} keyOf={keyOf} projectNameOf={() => "crewdeck"} isWithTester={(task) => task.id === "tested"} now={0} onClose={() => {}} onMoved={() => {}} onOpen={() => {}} />,
    );
    expect(html).toContain(">cancelled</span>");
  });

  it("says which waiting task is with the tester", () => {
    const board = (id: string) =>
      renderToStaticMarkup(
        <TaskBoard tasks={[{ ...task("waiting", 8), id }]} keyOf={keyOf} projectNameOf={() => "crewdeck"} isWithTester={(shown) => shown.id === "tested"} now={0} onClose={() => {}} onMoved={() => {}} onOpen={() => {}} />,
      );
    expect(board("tested")).toContain(">With the tester</span>");
    expect(board("other")).not.toContain("With the tester");
  });

  it("shows the empty message without tasks", () => {
    const html = renderToStaticMarkup(<TaskBoard tasks={[]} keyOf={keyOf} projectNameOf={() => "crewdeck"} isWithTester={(task) => task.id === "tested"} now={0} onClose={() => {}} onMoved={() => {}} onOpen={() => {}} />);
    expect(html).toContain("No tasks yet.");
    expect(html).not.toContain("Queued");
  });
});

describe("ActivityDock", () => {
  it("renders single-backtick spans in the expanded feed as inline code", () => {
    const event: TaskEvent = {
      seq: 1,
      taskId: "task",
      atMs: 1_000,
      kind: {
        type: "statusReported",
        sessionId: "session",
        state: "running",
        reason: "Checking `hello` before commit",
      },
    };
    const html = renderToStaticMarkup(
      <ActivityDock
        activity={[event]}
        keyOfTask={() => "DE-1"}
        expanded={true}
        onToggle={() => {}}
        now={1_500}
      />,
    );
    expect(html).toContain("<code>hello</code>");
    expect(html).not.toContain("`");
  });
});

describe("ExchangeLine", () => {
  it("renders the sent words as a bubble and the reply below", () => {
    const html = renderToStaticMarkup(
      <ExchangeLine project={null} text="please fix the build" reply="The crew has it under way." />,
    );
    expect(html).toContain("please fix the build");
    expect(html).toContain("The crew has it under way.");
  });

  it("renders single-backtick spans as inline code without showing the backticks", () => {
    const html = renderToStaticMarkup(
      <ExchangeLine project={null} text="add the command" reply="Use `hello` and then `crew status`." />,
    );
    expect(html).toContain("<code>hello</code>");
    expect(html).toContain("<code>crew status</code>");
    expect(html).not.toContain("`");
  });

  it("keeps multi-backtick runs literal instead of pairing single backticks", () => {
    const html = renderToStaticMarkup(
      <ExchangeLine project={null} text="add the command" reply={"Use ``echo `date` `` carefully."} />,
    );
    expect(html).toContain("Use ``echo `date` `` carefully.");
    expect(html).not.toContain("<code>");
  });

  it("escapes every other byte of the reply instead of trusting it as HTML", () => {
    const html = renderToStaticMarkup(
      <ExchangeLine project={null} text="add the command" reply={'Use `<b>hello</b>` and <img src=x>.'} />,
    );
    expect(html).toContain("<code>&lt;b&gt;hello&lt;/b&gt;</code>");
    expect(html).toContain("and &lt;img src=x&gt;.");
    expect(html).not.toContain("<img");
    expect(html).not.toContain("<b>hello</b>");
  });
});
