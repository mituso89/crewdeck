// @vitest-environment jsdom

import { invoke } from "@tauri-apps/api/core";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, Snapshot, Task, TaskRecord } from "@contract";

import { App } from "./App";
import { onStoreChanged, snapshot, steerTask, submitText, taskRecord } from "./ipc";
import { asked } from "./testCore";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
    submitText: vi.fn(),
    taskRecord: vi.fn(),
    steerTask: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const task: Task = {
  id: "task-1",
  projectId: "project-1",
  title: "Fix sync after sleep",
  brief: "Sync must survive sleep.",
  state: "waiting",
  number: 4,
  createdAtMs: 0,
  updatedAtMs: 0,
};

const openCard: Card = {
  id: "card-1",
  taskId: "task-1",
  title: "Pick a store",
  bodyHtml: "<p>?</p>",
  shape: { kind: "decision", options: [{ id: "a", label: "SQLite", recommended: true }] },
  purpose: "decision",
  createdAtMs: 0,
};

const otherCard: Card = { ...openCard, id: "card-2", title: "Another question" };

const snap: Snapshot = {
  lastSeq: 1,
  projects: [{ id: "project-1", name: "crewdeck", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 }],
  tasks: [task],
  taskKeys: [{ taskId: "task-1", key: "CR-4" }],
  openCards: [otherCard, openCard],
  activity: [],
  exchange: null,
};

const record: TaskRecord = {
  task,
  cards: [openCard],
  events: [],
  sessions: [
    {
      id: "s1",
      taskId: "task-1",
      agent: "devin",
      model: "swe-1",
      acpSessionId: "acp",
      state: "active",
      role: "builder",
      workerLocation: "local",
      createdAtMs: 0,
    },
  ],
  messages: [],
  startedAgainAs: [],
};

let root: Root | null = null;

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function renderApp(): Promise<HTMLElement> {
  const container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root?.render(<App />);
  });
  await flush();
  return container;
}

async function click(element: Element | null | undefined) {
  if (!element) {
    throw new Error("nothing to click");
  }
  await act(async () => {
    element.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
  await flush();
}

function byText(container: HTMLElement, selector: string, text: string): HTMLElement | undefined {
  return [...container.querySelectorAll<HTMLElement>(selector)].find((element) =>
    element.textContent?.includes(text),
  );
}

function recordDialog(container: HTMLElement): HTMLElement | null {
  return container.querySelector('[role="dialog"][aria-label="Task CR-4"]');
}

beforeEach(() => {
  vi.mocked(invoke).mockRejectedValue(new Error("unavailable"));
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(taskRecord).mockResolvedValue(record);
  vi.mocked(submitText).mockResolvedValue({} as Awaited<ReturnType<typeof submitText>>);
  vi.mocked(steerTask).mockResolvedValue({} as Awaited<ReturnType<typeof steerTask>>);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("App task record", () => {
  it("opens from a Tasks dock row and closes on Escape", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Tasks"]'));
    await click(byText(container, ".dock-list .row-open", "Fix sync after sleep"));
    expect(taskRecord).toHaveBeenCalledWith("task-1");
    expect(recordDialog(container)).not.toBeNull();
    expect(container.querySelector(".card:not(.record)")).toBeNull();

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    });
    expect(recordDialog(container)).toBeNull();
    expect(container.querySelector('article[aria-label="Another question"]')).not.toBeNull();
  });

  it("closes the record and shows the deck again when the record cannot be read", async () => {
    vi.mocked(taskRecord).mockRejectedValue(new Error("unknown task"));
    const container = await renderApp();
    await click(container.querySelector('[aria-label="Open CR-4"]'));
    expect(taskRecord).toHaveBeenCalledWith("task-1");
    expect(recordDialog(container)).toBeNull();
    expect(container.querySelector('article[aria-label="Another question"]')).not.toBeNull();
    expect(container.textContent).toContain("unknown task");
  });

  it("shows the backend's message when the record call is rejected with a command error", async () => {
    const actual = await vi.importActual<typeof import("./ipc")>("./ipc");
    vi.mocked(taskRecord).mockImplementation(actual.taskRecord);
    vi.mocked(invoke).mockImplementation((command) =>
      Promise.reject(command === "request" ? { message: "task task-1 not found" } : new Error("unavailable")),
    );
    const container = await renderApp();
    await click(container.querySelector('[aria-label="Open CR-4"]'));
    expect(invoke).toHaveBeenCalledWith(...asked("taskRecord", { taskId: "task-1" }));
    expect(container.textContent).toContain("task task-1 not found");
    expect(container.textContent).not.toContain("[object Object]");
  });

  it("opens from the task board and from a worker on the stage", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Task board"]'));
    await click(byText(container, ".board-row .row-open", "Fix sync after sleep"));
    expect(recordDialog(container)).not.toBeNull();
    expect(container.querySelector('[aria-label="Task board"][role="dialog"]')).toBeNull();

    await click(container.querySelector('button[aria-label="Close task record"]'));
    expect(recordDialog(container)).toBeNull();

    await click(container.querySelector('[aria-label="Open CR-4"]'));
    expect(recordDialog(container)).not.toBeNull();
  });

  it("shows the task's card in the deck and asks the assistant to settle it", async () => {
    const container = await renderApp();
    await click(container.querySelector('[aria-label="Open CR-4"]'));
    await click(byText(container, ".record-acts button", "Mark done"));
    expect(submitText).toHaveBeenCalledWith({
      projectId: "project-1",
      text: 'Please settle task CR-4 "Fix sync after sleep" (task-1) as done.',
    });
    expect(container.querySelector(".receipt")?.textContent).toBe("Asked the assistant to settle CR-4 as done.");

    await click(byText(container, ".record-acts button", "Open card"));
    expect(recordDialog(container)).toBeNull();
    expect(container.querySelector('article[aria-label="Pick a store"]')).not.toBeNull();
  });
});
