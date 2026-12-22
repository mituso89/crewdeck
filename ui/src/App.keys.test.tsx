// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, KeyboardView, Snapshot, Task } from "@contract";

import { App } from "./App";
import { answerCard, keyboard, markKeyLearned, markKeyShown, onStoreChanged, snapshot } from "./ipc";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
    answerCard: vi.fn(),
    keyboard: vi.fn(),
    markKeyLearned: vi.fn(),
    markKeyShown: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const task: Task = {
  id: "task-1",
  projectId: "project-1",
  title: "Fix sync after sleep",
  brief: "",
  state: "waiting",
  number: 4,
  createdAtMs: 0,
  updatedAtMs: 0,
};

const card: Card = {
  id: "card-1",
  taskId: "task-1",
  title: "Pick a store",
  bodyHtml: "<p>?</p>",
  shape: {
    kind: "decision",
    options: [
      { id: "a", label: "SQLite", recommended: true },
      { id: "b", label: "Postgres", recommended: false },
    ],
  },
  purpose: "decision",
  createdAtMs: 0,
};

const snap: Snapshot = {
  lastSeq: 1,
  projects: [{ id: "project-1", name: "crewdeck", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", crewAgent: "devin", createdAtMs: 0 }],
  tasks: [task],
  taskKeys: [{ taskId: "task-1", key: "CR-4" }],
  openCards: [card, { ...card, id: "card-2", title: "Another question" }],
  activity: [],
  exchange: null,
};

let root: Root | null = null;

async function flush() {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

async function renderApp(view: KeyboardView = { bindings: [], learned: [], shown: [] }): Promise<HTMLElement> {
  let stored = view;
  vi.mocked(keyboard).mockImplementation(() => Promise.resolve(stored));
  vi.mocked(markKeyLearned).mockImplementation((command) => {
    stored = { ...stored, learned: [...stored.learned, command] };
    return Promise.resolve(stored);
  });
  vi.mocked(markKeyShown).mockImplementation((command) => {
    stored = { ...stored, shown: [...stored.shown, command] };
    return Promise.resolve(stored);
  });
  return mountApp();
}

async function mountApp(): Promise<HTMLElement> {
  const container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root?.render(<App />);
  });
  await flush();
  return container;
}

async function press(key: string, init: KeyboardEventInit = {}): Promise<boolean> {
  const target = document.activeElement ?? document.body;
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  await act(async () => {
    target.dispatchEvent(event);
  });
  await flush();
  return event.defaultPrevented;
}

async function click(element: Element | null, detail = 1) {
  await act(async () => {
    element?.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail }));
  });
  await flush();
}

function board(container: HTMLElement): Element | null {
  return container.querySelector('[role="dialog"][aria-label="Task board"]');
}

function tip(): HTMLElement | null {
  return document.querySelector<HTMLElement>(".key-teach");
}

function boardButton(container: HTMLElement): HTMLButtonElement | null {
  return container.querySelector<HTMLButtonElement>('button[aria-label="Task board"]');
}

beforeEach(() => {
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(answerCard).mockResolvedValue({} as Awaited<ReturnType<typeof answerCard>>);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("keyboard shortcuts", () => {
  it("shows each bound key inside its button and hides unbound ones", async () => {
    const container = await renderApp();
    expect(boardButton(container)?.textContent).toBe("Ctrl+B");
    expect(container.querySelector('button[aria-label="Settings"]')?.textContent).toBe("Ctrl+,");
    expect(container.querySelector('button[aria-label="Put card aside"]')?.textContent).toBe("Ctrl+D");
    expect(container.querySelector('button[aria-label="Maximize card"]')?.textContent).toBe("");
    expect(container.querySelector('button[aria-label="Tasks"] .k')).toBeNull();
    const choices = [...container.querySelectorAll(".acts .btn")].map((button) => button.textContent);
    expect(choices).toEqual(["Postgres Ctrl+2", "SQLite Ctrl+1"]);
  });

  it("runs a rebound key, ignores the old one and shows the new key", async () => {
    const container = await renderApp({
      bindings: [
        { command: "board.toggle", keys: "Mod+Shift+O" },
        { command: "card.choose.2", keys: null },
      ],
      learned: [],
      shown: [],
    });
    expect(boardButton(container)?.textContent).toBe("Ctrl+Shift+O");
    expect(container.querySelector(".acts .btn")?.textContent).toBe("Postgres ");
    await press("b", { ctrlKey: true });
    expect(board(container)).toBeNull();
    await press("O", { ctrlKey: true, shiftKey: true });
    expect(board(container)).not.toBeNull();
    expect(markKeyLearned).toHaveBeenCalledWith("board.toggle");
    await press("2", { ctrlKey: true });
    expect(answerCard).not.toHaveBeenCalled();
  });

  it("teaches a key once after a mouse click and stops once the key is used", async () => {
    const container = await renderApp();
    await click(boardButton(container));
    expect(tip()?.textContent).toContain("Ctrl+B");
    expect(tip()?.textContent).toContain("Open or close the task board");
    await click(document.querySelector('button[aria-label="Dismiss tip"]'));
    expect(tip()).toBeNull();
    await click(boardButton(container));
    expect(tip()).toBeNull();
    await press("b", { ctrlKey: true });
    expect(markKeyLearned).toHaveBeenCalledWith("board.toggle");
  });

  it("never shows a tip again after a restart once it was shown", async () => {
    const first = await renderApp();
    await click(boardButton(first));
    expect(tip()?.textContent).toContain("Ctrl+B");
    expect(markKeyShown).toHaveBeenCalledWith("board.toggle");
    act(() => root?.unmount());
    document.body.innerHTML = "";

    const second = await mountApp();
    await click(boardButton(second));
    expect(tip()).toBeNull();
    await click(second.querySelector('button[aria-label="Settings"]'));
    expect(tip()?.textContent).toContain("Ctrl+,");
  });

  it("does not teach a key already learned or a click made from the keyboard", async () => {
    const container = await renderApp({ bindings: [], learned: ["board.toggle"], shown: [] });
    await click(boardButton(container));
    expect(tip()).toBeNull();
    await click(container.querySelector('button[aria-label="Put card aside"]'), 0);
    expect(tip()).toBeNull();
    await click(container.querySelector('button[aria-label="Settings"]'));
    expect(tip()?.textContent).toContain("Ctrl+,");
  });

  it("teaches a card choice clicked with the mouse", async () => {
    const container = await renderApp();
    await click(container.querySelectorAll(".acts .btn")[1]);
    expect(answerCard).toHaveBeenCalledWith({ cardId: "card-1", optionId: "a", note: null });
    expect(tip()?.textContent).toContain("Ctrl+1");
    expect(tip()?.textContent).toContain("Answer with choice 1, the recommended one");
  });

  it("leaves typing keys alone in text fields but keeps the ones that work there", async () => {
    const container = await renderApp();
    const input = container.querySelector<HTMLInputElement>(".input input");
    act(() => input?.focus());
    expect(await press("b", { ctrlKey: true })).toBe(false);
    expect(board(container)).toBeNull();
    expect(await press("e", { ctrlKey: true })).toBe(true);
    const reply = container.querySelector<HTMLInputElement>(".reply input");
    expect(document.activeElement).toBe(reply);
    expect(await press("1", { ctrlKey: true })).toBe(true);
    expect(answerCard).toHaveBeenCalledWith({ cardId: "card-1", optionId: "a", note: null });
    await press("l", { ctrlKey: true });
    expect(document.activeElement).toBe(input);
    await press("k", { ctrlKey: true });
    expect(document.querySelector('[role="dialog"][aria-label="Command search"]')).not.toBeNull();
  });

  it("switches deck views and puts the card aside by key", async () => {
    const container = await renderApp();
    await press("2", { altKey: true, code: "Digit2" });
    await press("3", { altKey: true, code: "Digit3" });
    expect(container.querySelector('section[aria-label="Conversation"]')).not.toBeNull();
    await press("¡", { altKey: true, code: "Digit1" });
    expect(container.querySelector('section[aria-label="Cards waiting"]')).not.toBeNull();
    await press("2", { altKey: true, code: "Digit2" });
    expect(container.querySelector('article[aria-label="Pick a store"]')).not.toBeNull();
    await press("d", { ctrlKey: true });
    expect(container.querySelector('article[aria-label="Pick a store"]')).toBeNull();
    expect(container.querySelector('article[aria-label="Another question"]')).not.toBeNull();
  });

  it("shows the current key on command search rows", async () => {
    await renderApp({ bindings: [{ command: "board.toggle", keys: "Mod+Shift+O" }], learned: [], shown: [] });
    await press("k", { ctrlKey: true });
    const row = [...document.querySelectorAll('[role="option"]')].find((option) =>
      option.textContent?.includes("Open the task board"),
    );
    expect(row?.querySelector(".search-keys")?.textContent).toBe("Ctrl+Shift+O");
    const dock = [...document.querySelectorAll('[role="option"]')].find((option) =>
      option.textContent?.includes("Unfold the Tasks dock"),
    );
    expect(dock?.querySelector(".search-keys")).toBeNull();
  });
});
