// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Snapshot, Task, TaskRecord } from "@contract";

import { App } from "./App";
import { GLANCE_DELAY_MS } from "./glance";
import { onStoreChanged, snapshot, taskRecord } from "./ipc";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
    taskRecord: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const task: Task = {
  id: "task-1",
  projectId: "project-1",
  title: "Fix sync after sleep",
  brief: "Sync must survive sleep.",
  state: "running",
  number: 4,
  createdAtMs: 0,
  updatedAtMs: 0,
};

const snap: Snapshot = {
  lastSeq: 1,
  projects: [{ id: "project-1", name: "crewdeck", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 }],
  tasks: [task],
  taskKeys: [{ taskId: "task-1", key: "CR-4" }],
  openCards: [],
  activity: [],
  exchange: null,
};

const record: TaskRecord = {
  task,
  cards: [],
  events: [
    { seq: 1, taskId: "task-1", atMs: 0, kind: { type: "stateChanged", from: "queued", to: "running" } },
    {
      seq: 2,
      taskId: "task-1",
      atMs: 0,
      kind: { type: "statusReported", sessionId: "s1", state: "running", reason: "Replaying the sleep test" },
    },
  ],
  sessions: [
    {
      id: "s1",
      taskId: "task-1",
      agent: "claude",
      model: "sonnet",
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

async function fire(element: Element | null | undefined, event: Event) {
  if (!element) {
    throw new Error("no element");
  }
  await act(async () => {
    element.dispatchEvent(event);
  });
  await flush();
}

const enter = (element: Element | null | undefined) =>
  fire(element, new MouseEvent("pointerover", { bubbles: true, relatedTarget: document.body }));
const leave = (element: Element | null | undefined) =>
  fire(element, new MouseEvent("pointerout", { bubbles: true, relatedTarget: document.body }));
const click = (element: Element | null | undefined) => fire(element, new MouseEvent("click", { bubbles: true }));

async function rest(ms = GLANCE_DELAY_MS) {
  await act(async () => {
    vi.advanceTimersByTime(ms);
  });
  await flush();
}

async function key(name: string) {
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: name }));
  });
}

function glance(): HTMLElement | null {
  return document.querySelector('[role="tooltip"]');
}

function dockRow(container: HTMLElement): HTMLElement | null {
  return container.querySelector(".dock-list .row-open");
}

function worker(container: HTMLElement): Element | null {
  return container.querySelector('[aria-label="Open CR-4"]');
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(taskRecord).mockResolvedValue(record);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
  vi.useRealTimers();
});

describe("App task summaries", () => {
  it("shows a framed summary beside a Tasks dock row after a rest, outside the list", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Tasks"]'));
    const row = dockRow(container);
    await enter(row);
    await rest(GLANCE_DELAY_MS - 1);
    expect(glance()).toBeNull();
    await rest(1);

    const shown = glance();
    expect(shown).not.toBeNull();
    expect(shown?.closest('[role="list"]')).toBeNull();
    expect(shown?.textContent).toContain("CR-4");
    expect(shown?.textContent).toContain("WORKING");
    expect(shown?.textContent).toContain("Fix sync after sleep");
    expect(shown?.textContent).toContain("crewdeck");
    expect(shown?.textContent).toContain("Replaying the sleep test");
    expect(shown?.textContent).not.toContain("sonnet");
    expect(row?.getAttribute("aria-describedby")).toBe(shown?.id);
    expect(taskRecord).toHaveBeenCalledWith("task-1");

    await leave(row);
    expect(glance()).toBeNull();
    expect(row?.hasAttribute("aria-describedby")).toBe(false);
  });

  it("closes on Escape before the dock does", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Tasks"]'));
    await enter(dockRow(container));
    await rest();
    expect(glance()).not.toBeNull();

    await key("Escape");
    expect(glance()).toBeNull();
    expect(dockRow(container)).not.toBeNull();

    await key("Escape");
    expect(dockRow(container)).toBeNull();
  });

  it("hides for command search so one Escape closes the search", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Tasks"]'));
    await enter(dockRow(container));
    await rest();
    expect(glance()).not.toBeNull();

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true }));
    });
    await flush();
    const input = document.querySelector<HTMLInputElement>('[aria-label="Command search"] input');
    expect(input).not.toBeNull();
    expect(glance()).toBeNull();

    await act(async () => {
      input?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    await flush();
    expect(document.querySelector('[aria-label="Command search"]')).toBeNull();
    expect(dockRow(container)).not.toBeNull();
  });

    it("shows on keyboard focus and hides on blur, but not when focus comes from a press", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Tasks"]'));
    const row = dockRow(container);
    await act(async () => row?.focus());
    await rest();
    expect(glance()?.textContent).toContain("CR-4");
    await act(async () => row?.blur());
    expect(glance()).toBeNull();

    await fire(row, new MouseEvent("pointerdown", { bubbles: true }));
    await act(async () => row?.focus());
    await rest();
    expect(glance()).toBeNull();
  });

  it("holds the orbit and adds the worker's model when resting on a worker", async () => {
    const container = await renderApp();
    const dot = worker(container);
    const orbit = container.querySelector(".orbit");
    await enter(dot);
    expect(orbit?.classList.contains("held")).toBe(false);
    await rest();

    expect(glance()?.textContent).toContain("CR-4");
    expect(glance()?.textContent).toContain("claude · sonnet");
    expect(orbit?.classList.contains("held")).toBe(true);
    expect(dot?.getAttribute("aria-describedby")).toBe(glance()?.id);

    await leave(dot);
    expect(glance()).toBeNull();
    expect(orbit?.classList.contains("held")).toBe(false);
  });

  it("still opens the task record on click and leaves no summary behind", async () => {
    const container = await renderApp();
    await click(container.querySelector('button[aria-label="Tasks"]'));
    const row = dockRow(container);
    await enter(row);
    await rest();
    expect(glance()).not.toBeNull();

    await fire(row, new MouseEvent("pointerdown", { bubbles: true }));
    await click(row);
    expect(container.querySelector('[role="dialog"][aria-label="Task CR-4"]')).not.toBeNull();
    await rest();
    expect(glance()).toBeNull();

    await enter(worker(container));
    await rest();
    expect(glance()).toBeNull();
  });

  it("leaves no worker summary behind after the record covers the stage and closes", async () => {
    const container = await renderApp();
    const dot = worker(container);
    const orbit = container.querySelector(".orbit");
    await enter(dot);
    await rest();
    expect(glance()).not.toBeNull();

    await fire(dot, new MouseEvent("pointerdown", { bubbles: true }));
    await click(dot);
    expect(container.querySelector('[role="dialog"][aria-label="Task CR-4"]')).not.toBeNull();
    await key("Escape");
    await flush();
    expect(container.querySelector('[role="dialog"][aria-label="Task CR-4"]')).toBeNull();
    await rest();
    expect(glance()).toBeNull();
    expect(orbit?.classList.contains("held")).toBe(false);

    await act(async () => (dot as SVGElement | null)?.focus());
    await rest();
    expect(glance()?.textContent).toContain("CR-4");
    expect(orbit?.classList.contains("held")).toBe(true);
  });
});
