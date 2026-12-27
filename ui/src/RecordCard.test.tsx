// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, type Mock, vi } from "vitest";

import type { TaskRecord } from "@contract";

import { RecordCard } from "./RecordCard";
import type { LinkedTask, TaskRequest } from "./record";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let root: Root | null = null;

const MIN = 60_000;

function sample(state: TaskRecord["task"]["state"] = "running"): TaskRecord {
  return {
    task: {
      id: "task-1",
      projectId: "p",
      title: "Fix sync after sleep",
      brief: "Sync must survive sleep.",
      state,
      number: 4,
      createdAtMs: 0,
      updatedAtMs: 30 * MIN,
    },
    cards: [
      {
        id: "card-open",
        taskId: "task-1",
        title: "Pick a store",
        bodyHtml: "<p>?</p>",
        shape: { kind: "decision", options: [{ id: "a", label: "SQLite", recommended: true }] },
        purpose: "decision",
        createdAtMs: 20 * MIN,
      },
      {
        id: "card-done",
        taskId: "task-1",
        title: "Heads up",
        bodyHtml: "<p>fyi</p>",
        shape: { kind: "note" },
        purpose: "note",
        createdAtMs: 10 * MIN,
        resolvedAtMs: 12 * MIN,
      },
    ],
    events: [
      { seq: 1, taskId: "task-1", atMs: 0, kind: { type: "created", title: "Fix sync after sleep" } },
      { seq: 2, taskId: "task-1", atMs: 5 * MIN, kind: { type: "stateChanged", from: "queued", to: "running" } },
      {
        seq: 3,
        taskId: "task-1",
        atMs: 25 * MIN,
        kind: { type: "statusReported", sessionId: "s1", state: "running", reason: "Reproduced the bug" },
      },
    ],
    sessions: [
      {
        id: "s1",
        taskId: "task-1",
        agent: "devin",
        model: "swe-1",
        acpSessionId: "acp",
        worktreePath: "/tmp/worktrees/task-1",
        state: "active",
        role: "builder",
      workerLocation: "local",
        createdAtMs: 5 * MIN,
      },
    ],
    messages: [
      {
        id: "m1",
        seq: 1,
        recipient: { type: "crewSession", sessionId: "s1" },
        body: { type: "userText", text: "Opening brief" },
        createdAtMs: 5 * MIN,
        deliveryAttempts: 0,
      },
      {
        id: "m2",
        seq: 2,
        recipient: { type: "assistant" },
        body: { type: "crewReport", sessionId: "s1", report: "Found the race in the resume handler." },
        createdAtMs: 15 * MIN,
        deliveryAttempts: 0,
      },
      {
        id: "m3",
        seq: 3,
        recipient: { type: "assistant" },
        body: { type: "cardPosted", sessionId: "s1", cardId: "card-open" },
        createdAtMs: 20 * MIN,
        deliveryAttempts: 0,
      },
      {
        id: "m4",
        seq: 4,
        recipient: { type: "crewSession", sessionId: "s1" },
        body: { type: "userText", text: "Keep the old API" },
        createdAtMs: 22 * MIN,
        deliveryAttempts: 0,
      },
    ],
    startedAgainAs: [],
  };
}

interface Handlers {
  onClose: Mock<() => void>;
  onShowCard: Mock<(cardId: string) => void>;
  onRequest: Mock<(request: TaskRequest) => void>;
  onSteer: Mock<(text: string) => Promise<void>>;
  onOpenTask: Mock<(taskId: string) => void>;
  onStartAgain: Mock<() => Promise<void>>;
}

function render(
  record: TaskRecord,
  linkedTask: (id: string) => LinkedTask = (id) => ({ id, key: id, finished: true }),
): { container: HTMLElement; handlers: Handlers } {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const handlers: Handlers = {
    onClose: vi.fn(),
    onShowCard: vi.fn(),
    onRequest: vi.fn(),
    onSteer: vi.fn<(text: string) => Promise<void>>(() => Promise.resolve()),
    onOpenTask: vi.fn(),
    onStartAgain: vi.fn<() => Promise<void>>(() => new Promise(() => {})),
  };
  root = createRoot(container);
  act(() => {
    root?.render(
      <RecordCard
        record={record}
        taskKey="CR-4"
        projectName="crewdeck"
        now={30 * MIN}
        shownCardIds={new Set(["card-open"])}
        onClose={handlers.onClose}
        onShowCard={handlers.onShowCard}
        onRequest={handlers.onRequest}
        onSteer={handlers.onSteer}
        linkedTask={linkedTask}
        onOpenTask={handlers.onOpenTask}
        onStartAgain={handlers.onStartAgain}
        onMovePreview={() => new Promise(() => {})}
        onMove={() => Promise.resolve(null)}
        onLateMoveResult={() => {}}
      />,
    );
  });
  return { container, handlers };
}

function tab(container: HTMLElement, name: string): HTMLButtonElement {
  const found = [...container.querySelectorAll<HTMLButtonElement>('[role="tab"]')].find((button) =>
    button.textContent?.startsWith(name),
  );
  if (!found) {
    throw new Error(`no tab ${name}`);
  }
  return found;
}

function button(container: HTMLElement, label: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (candidate) => candidate.textContent?.trim() === label,
  );
}

function click(element: HTMLElement) {
  act(() => {
    element.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
}

function changedValue(container: HTMLElement): string | null | undefined {
  const terms = [...container.querySelectorAll(".record-grid dt")];
  return terms.find((term) => term.textContent === "Changed")?.nextElementSibling?.textContent;
}

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
});

describe("RecordCard", () => {
  it("tells the files the worker got from those it did not get", () => {
    const file = (id: string, name: string) => ({ id, name, mediaType: "text/plain" as const, sizeBytes: 5 });
    const { container } = render({
      ...sample(),
      attachments: [file("a", "a.txt"), file("b", "b.txt")],
      sentAttachments: ["a"],
    });
    const row = (label: string) =>
      [...container.querySelectorAll("dt")].find((term) => term.textContent === label)?.nextElementSibling?.textContent;
    expect(row("Attached")).toContain("a.txt");
    expect(row("Attached")).not.toContain("b.txt");
    expect(row("Not sent")).toContain("b.txt");
  });

  it("shows the status chip, title, tabs and the info grid", () => {
    const { container } = render(sample("waiting"));
    expect(container.querySelector(".kind.state")?.textContent).toBe("WAITING ON YOU");
    expect(container.querySelector("h3")?.textContent).toBe("Fix sync after sleep");
    expect([...container.querySelectorAll('[role="tab"]')].map((item) => item.textContent)).toEqual([
      "Info",
      "Timeline",
      "Cards2",
      "Activity",
      "Worker",
    ]);
    expect(tab(container, "Info").getAttribute("aria-selected")).toBe("true");
    const grid = container.querySelector(".record-grid")?.textContent ?? "";
    expect(grid).toContain("Sync must survive sleep.");
    expect(grid).toContain("Reproduced the bug");
    expect(grid).toContain("devin · swe-1");
    expect(grid).toContain("/tmp/worktrees/task-1");
    expect(grid).toContain("2 sent · 1 open");
  });

  it("says a task changed under a minute ago changed now", () => {
    const { container } = render(sample());
    expect(changedValue(container)).toBe("now");
  });

  it("says how long ago an older change was", () => {
    const { container } = render({ ...sample(), task: { ...sample().task, updatedAtMs: 25 * MIN } });
    expect(changedValue(container)).toBe("5m ago");
  });

  it("draws one bar per lane on the timeline", () => {
    const { container } = render(sample());
    click(tab(container, "Timeline"));
    expect(tab(container, "Timeline").getAttribute("aria-selected")).toBe("true");
    const lanes = [...container.querySelectorAll(".lane")].map((lane) => ({
      label: lane.querySelector(".lane-label")?.textContent,
      total: lane.querySelector(".lane-total")?.textContent,
      bars: lane.querySelectorAll(".lane-bar").length,
    }));
    expect(lanes).toEqual([
      { label: "Working", total: "25m", bars: 1 },
      { label: "Waiting on you", total: "0m", bars: 0 },
      { label: "In line", total: "5m", bars: 1 },
      { label: "In review", total: "0m", bars: 0 },
    ]);
  });

  it("lists the task's cards and opens one still in the deck", () => {
    const { container, handlers } = render(sample());
    click(tab(container, "Cards"));
    const rows = [...container.querySelectorAll(".record-card-row")];
    expect(rows.map((row) => row.querySelector(".title")?.textContent)).toEqual(["Pick a store", "Heads up"]);
    expect(rows[1].querySelector("button")).toBeNull();
    click(rows[0].querySelector("button") as HTMLButtonElement);
    expect(handlers.onShowCard).toHaveBeenCalledWith("card-open");
  });

  it("shows only this task's activity, newest first", () => {
    const { container } = render(sample());
    click(tab(container, "Activity"));
    const rows = [...container.querySelectorAll(".record-activity-row .title")].map((row) => row.textContent);
    expect(rows).toEqual(["Reported: Reproduced the bug", "Started", "Created"]);
  });

  it("shows the worker transcript and sends a steer on Enter", async () => {
    const { container, handlers } = render(sample());
    click(tab(container, "Worker"));
    const lines = [...container.querySelectorAll(".transcript > .line")];
    expect(lines.map((line) => line.className.replace("line ", ""))).toEqual([
      "brief",
      "said",
      "card-mention",
      "steer",
    ]);
    expect(lines[3].textContent).toBe("STEERED Keep the old API");
    expect(container.querySelector(".worker-status")?.textContent).toBe("Working");
    click(lines[2].querySelector("button") as HTMLButtonElement);
    expect(handlers.onShowCard).toHaveBeenCalledWith("card-open");

    const input = container.querySelector<HTMLInputElement>('input[aria-label="Steer the worker"]');
    expect(input?.disabled).toBe(false);
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
      setter?.call(input, "  try the other fix ");
      input?.dispatchEvent(new Event("input", { bubbles: true }));
    });
    act(() => {
      for (const modifier of [{ ctrlKey: true }, { altKey: true }, { metaKey: true }]) {
        input?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, ...modifier }));
      }
    });
    expect(handlers.onSteer).not.toHaveBeenCalled();
    await act(async () => {
      input?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
      await Promise.resolve();
    });
    expect(handlers.onSteer).toHaveBeenCalledWith("try the other fix");
    expect(input?.value).toBe("");
  });

  it("does not present a steer the assistant sent as the person's own", () => {
    const record = sample();
    record.messages.push({
      id: "m-assistant",
      seq: 99,
      recipient: { type: "crewSession", sessionId: "s1" },
      body: { type: "userText", text: "rebase on main first" },
      createdAtMs: 28 * MIN,
      deliveryAttempts: 0,
    });
    const { container } = render(record);
    click(tab(container, "Worker"));
    const steer = [...container.querySelectorAll(".transcript > .line.steer")].find((line) =>
      line.textContent?.includes("rebase on main first"),
    );
    expect(steer?.textContent).toBe("STEERED rebase on main first");
    expect(steer?.textContent).not.toContain("›");
  });

  it("cannot steer a finished task", () => {
    const { container } = render(sample("done"));
    click(tab(container, "Worker"));
    expect(container.querySelector<HTMLInputElement>('input[aria-label="Steer the worker"]')?.disabled).toBe(true);
  });

  it("offers cancel, mark done and open card in the action bar", () => {
    const { container, handlers } = render(sample());
    click(button(container, "Cancel task") as HTMLButtonElement);
    click(button(container, "Mark done") as HTMLButtonElement);
    click(button(container, "Open card") as HTMLButtonElement);
    click(container.querySelector('button[aria-label="Close task record"]') as HTMLButtonElement);
    expect(handlers.onRequest.mock.calls).toEqual([["cancel"], ["done"]]);
    expect(handlers.onShowCard).toHaveBeenCalledWith("card-open");
    expect(handlers.onClose).toHaveBeenCalled();
  });

  it("drops the task actions once the task is settled", () => {
    const finished = sample("done");
    finished.cards = [];
    const { container } = render(finished);
    expect(button(container, "Cancel task")).toBeUndefined();
    expect(button(container, "Mark done")).toBeUndefined();
    expect(button(container, "Open card")).toBeUndefined();
    expect(tab(container, "Cards").textContent).toBe("Cards");
  });
});

function discarded(savedHead: string | undefined, startedAgainAs: string[] = []): TaskRecord {
  const base = sample("done");
  return {
    ...base,
    startedAgainAs,
    events: [
      ...base.events,
      {
        seq: 9,
        taskId: "task-1",
        atMs: 26 * MIN,
        kind: {
          type: "localDiscarded",
          cardId: "card-done",
          branch: "crewdeck/task/task-1",
          base: "main",
          head: "aaa",
          keptRef: "refs/crewdeck/kept/task-1",
          savedHead,
        },
      },
    ],
  };
}

describe("Start again", () => {
  it("is offered only on a discarded task", () => {
    expect(button(render(sample("done")).container, "Start again")).toBeUndefined();
    act(() => root?.unmount());
    expect(button(render(discarded("aaa")).container, "Start again")).toBeDefined();
  });

  it("starts once however often it is pressed while the request runs", () => {
    const { container, handlers } = render(discarded("aaa"));
    const start = button(container, "Start again");
    if (!start) {
      throw new Error("no Start again button");
    }
    click(start);
    click(start);
    expect(handlers.onStartAgain).toHaveBeenCalledTimes(1);
    expect(start.disabled).toBe(true);
  });

  it("says when the saved work holds unfinished edits", () => {
    expect(render(discarded("bbb")).container.textContent).toContain("never committed or reviewed");
    act(() => root?.unmount());
    document.body.innerHTML = "";
    expect(render(discarded("aaa")).container.textContent).not.toContain("never committed or reviewed");
    act(() => root?.unmount());
    document.body.innerHTML = "";
    expect(render(discarded(undefined)).container.textContent).toContain("May include unfinished edits");
  });

  it("links to the open task that continues the work instead of offering another", () => {
    const { container, handlers } = render(discarded("aaa", ["task-2"]), (id) => ({ id, key: "CR-9", finished: false }));
    expect(button(container, "Start again")).toBeUndefined();
    const link = button(container, "CR-9");
    if (!link) {
      throw new Error("no link to the new task");
    }
    click(link);
    expect(handlers.onOpenTask).toHaveBeenCalledWith("task-2");
  });

  it("is offered again once the earlier new task is finished", () => {
    const { container } = render(discarded("aaa", ["task-2"]), (id) => ({ id, key: "CR-9", finished: true }));
    expect(button(container, "Start again")).toBeDefined();
    expect(button(container, "CR-9")).toBeDefined();
  });

  it("shows on the new task where its work came from", () => {
    const base = sample("running");
    const { container } = render(
      {
        ...base,
        events: [
          {
            seq: 1,
            taskId: "task-1",
            atMs: 0,
            kind: {
              type: "startedAgain",
              saved: { fromTaskId: "task-0", base: "main", head: "aaa", start: "bbb" },
            },
          },
        ],
      },
      (id) => ({ id, key: "CR-3", finished: true }),
    );
    expect(button(container, "CR-3")).toBeDefined();
    expect(container.textContent).toContain("never committed or reviewed");
  });
});
