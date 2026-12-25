// @vitest-environment jsdom

import { act, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, Snapshot, Task, TaskRecord } from "@contract";

import { App } from "./App";
import { answerCard, onStoreChanged, snapshot, taskRecord } from "./ipc";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
    taskRecord: vi.fn(),
    answerCard: vi.fn(),
  };
});

vi.mock("./SettingsPage", () => ({
  SettingsPage: ({ onClose }: { onClose: () => void }) => {
    useEffect(() => {
      const onKey = (event: KeyboardEvent) => {
        if (event.key === "Escape") {
          onClose();
        }
      };
      window.addEventListener("keydown", onKey);
      return () => window.removeEventListener("keydown", onKey);
    }, [onClose]);
    return <main aria-label="Settings page" />;
  },
}));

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

const first: Card = {
  id: "card-1",
  taskId: "task-1",
  title: "Pick a store",
  bodyHtml: "<p>?</p>",
  shape: { kind: "decision", options: [{ id: "a", label: "SQLite", recommended: true }] },
  purpose: "decision",
  createdAtMs: 0,
};

const second: Card = { ...first, id: "card-2", title: "Another question" };

const snap: Snapshot = {
  lastSeq: 1,
  projects: [{ id: "project-1", name: "crewdeck", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 }],
  tasks: [task],
  taskKeys: [{ taskId: "task-1", key: "CR-4" }],
  openCards: [first, second],
  activity: [],
  exchange: null,
};

const record: TaskRecord = { task, cards: [], events: [], sessions: [], messages: [], startedAgainAs: [] };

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

async function press(key: string, init: KeyboardEventInit = {}) {
  const target = document.activeElement ?? document.body;
  await act(async () => {
    target.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
  });
  await flush();
}

async function openSearch() {
  await press("k", { ctrlKey: true });
}

async function type(text: string) {
  const input = searchInput();
  if (!input) {
    throw new Error("search is not open");
  }
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, text);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

function searchInput(): HTMLInputElement | null {
  return document.querySelector<HTMLInputElement>('[role="dialog"][aria-label="Command search"] input');
}

function rows(): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>('[role="option"]')];
}

function activeRow(): HTMLElement | undefined {
  return rows().find((row) => row.getAttribute("aria-selected") === "true");
}

function board(container: HTMLElement): Element | null {
  return container.querySelector('[role="dialog"][aria-label="Task board"]');
}

beforeEach(() => {
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(taskRecord).mockResolvedValue(record);
  vi.mocked(answerCard).mockResolvedValue({} as Awaited<ReturnType<typeof answerCard>>);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("command search", () => {
  it("opens with Ctrl+K or Cmd+K, focused and grouped, and closes on a second press", async () => {
    await renderApp();
    await openSearch();
    expect(document.activeElement).toBe(searchInput());
    const labels = [...document.querySelectorAll(".search-label")].map((label) => label.textContent);
    expect(labels).toEqual(["Window", "Cards", "Tasks"]);
    expect(document.querySelector(".search-foot")?.textContent).toContain("Enter run");
    await press("k", { ctrlKey: true });
    expect(searchInput()).toBeNull();
    await press("k", { metaKey: true });
    expect(searchInput()).not.toBeNull();
  });

  it("filters as you type and runs the chosen command with Enter", async () => {
    const container = await renderApp();
    await openSearch();
    await type("task brd");
    expect(activeRow()?.textContent).toContain("Open the task board");
    await press("Enter");
    expect(searchInput()).toBeNull();
    expect(board(container)).not.toBeNull();
  });

  it("moves the choice with the arrow keys", async () => {
    const container = await renderApp();
    await openSearch();
    await type("dock");
    expect(activeRow()?.textContent).toContain("Unfold the Tasks dock");
    await press("ArrowDown");
    expect(activeRow()?.textContent).toContain("Unfold the Activity dock");
    await press("ArrowUp");
    await press("ArrowUp");
    expect(activeRow()?.textContent).toContain("Unfold the Activity dock");
    await press("Enter");
    expect(container.querySelector('button[aria-label="Activity"]')?.getAttribute("aria-expanded")).toBe("true");
  });

  it("restores focus on Escape without closing what is underneath", async () => {
    const container = await renderApp();
    await press("b", { ctrlKey: true });
    const input = container.querySelector<HTMLTextAreaElement>(".input textarea");
    act(() => input?.focus());
    await openSearch();
    await press("Escape");
    expect(searchInput()).toBeNull();
    expect(document.activeElement).toBe(input);
    expect(board(container)).not.toBeNull();
  });

  it("ignores other shortcuts while open", async () => {
    const container = await renderApp();
    await openSearch();
    await press("b", { ctrlKey: true });
    expect(board(container)).toBeNull();
    expect(searchInput()).not.toBeNull();
  });

  it("shows why a command cannot run and does not run it", async () => {
    vi.mocked(snapshot).mockResolvedValue({ ...snap, openCards: [] });
    await renderApp();
    await openSearch();
    await type("maximize");
    const row = rows().find((candidate) => candidate.textContent?.includes("Maximize the card"));
    expect(row?.getAttribute("aria-disabled")).toBe("true");
    expect(row?.textContent).toContain("No card to act on");
    expect(activeRow()).toBeUndefined();
    await press("Enter");
    expect(searchInput()).not.toBeNull();
  });

  it("puts the shown card aside and opens a task record", async () => {
    const container = await renderApp();
    expect(container.querySelector('article[aria-label="Pick a store"]')).not.toBeNull();
    await press("b", { ctrlKey: true });
    await openSearch();
    await type("aside");
    expect(activeRow()?.textContent).toContain("Keep “Pick a store” in the card list for later");
    await press("Enter");
    expect(board(container)).toBeNull();
    expect(container.querySelector('article[aria-label="Pick a store"]')).toBeNull();
    expect(container.querySelector('article[aria-label="Another question"]')).not.toBeNull();

    await openSearch();
    await type("cr-4");
    await act(async () => {
      activeRow()?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    await flush();
    expect(taskRecord).toHaveBeenCalledWith("task-1");
    expect(container.querySelector('[role="dialog"][aria-label="Task CR-4"]')).not.toBeNull();
  });

  it("answers the shown card by its choice", async () => {
    await renderApp();
    await openSearch();
    await type("sqlite");
    expect(activeRow()?.textContent).toContain("Answer “SQLite”");
    await press("Enter");
    expect(answerCard).toHaveBeenCalledWith({ cardId: "card-1", optionId: "a", note: null });
  });

  it("works from settings and leaves them to run a home command", async () => {
    const container = await renderApp();
    await press(",", { ctrlKey: true });
    expect(container.querySelector('[aria-label="Settings page"]')).not.toBeNull();
    await openSearch();
    await press("Escape");
    expect(searchInput()).toBeNull();
    expect(container.querySelector('[aria-label="Settings page"]')).not.toBeNull();

    await openSearch();
    await type("sleep");
    await press("Enter");
    expect(container.querySelector('[aria-label="Settings page"]')).toBeNull();
    expect(container.querySelector('[role="dialog"][aria-label="Task CR-4"]')).not.toBeNull();
  });

  it("focuses the message input from search", async () => {
    const container = await renderApp();
    await openSearch();
    await type("write");
    await press("Enter");
    expect(document.activeElement).toBe(container.querySelector(".input textarea"));
  });
});
