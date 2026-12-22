// @vitest-environment jsdom

import { invoke } from "@tauri-apps/api/core";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, Snapshot, Task } from "@contract";

import { App } from "./App";
import { answerCard, onStoreChanged, snapshot } from "./ipc";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
    answerCard: vi.fn(),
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

const mergeCard: Card = {
  id: "card-1",
  taskId: "task-1",
  title: "Land the sync fix?",
  bodyHtml: "<p>diff</p>",
  shape: {
    kind: "decision",
    options: [
      { id: "land", label: "Land", recommended: true },
      { id: "keep", label: "Keep", recommended: false },
      { id: "discard", label: "Discard", recommended: false },
    ],
  },
  purpose: "merge",
  createdAtMs: 0,
};

const snap: Snapshot = {
  lastSeq: 1,
  projects: [{ id: "project-1", name: "crewdeck", repoPath: "/repo", care: "default", workerLocation: "local", crewAgent: "devin", createdAtMs: 0 }],
  tasks: [task],
  taskKeys: [{ taskId: "task-1", key: "CR-4" }],
  openCards: [mergeCard],
  activity: [],
  exchange: null,
};

let root: Root | null = null;

async function flush() {
  await act(async () => {
    for (let turn = 0; turn < 6; turn += 1) {
      await Promise.resolve();
    }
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

async function press(key: string, init: KeyboardEventInit = {}): Promise<boolean> {
  const target = document.activeElement ?? document.body;
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init });
  await act(async () => {
    target.dispatchEvent(event);
  });
  await flush();
  return event.defaultPrevented;
}

function button(container: HTMLElement, label: string): HTMLButtonElement {
  const found = [...container.querySelectorAll<HTMLButtonElement>(".acts:not([hidden]) button")].find((candidate) =>
    candidate.textContent?.includes(label),
  );
  if (!found) {
    throw new Error(`no button ${label}`);
  }
  return found;
}

async function click(element: Element, detail = 1) {
  await act(async () => {
    element.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true, detail }));
  });
  await flush();
}

const dialog = (container: HTMLElement) => container.querySelector('[role="alertdialog"]');

beforeEach(() => {
  vi.mocked(invoke).mockRejectedValue(new Error("unavailable"));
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

describe("confirming Discard", () => {
  it("asks first when the button is pressed and discards only on Discard work", async () => {
    const container = await renderApp();
    await click(button(container, "Discard"));
    expect(answerCard).not.toHaveBeenCalled();
    expect(dialog(container)).not.toBeNull();
    expect(document.activeElement?.textContent).toBe("Go back");
    await click(button(container, "Discard work"));
    expect(answerCard).toHaveBeenCalledTimes(1);
    expect(vi.mocked(answerCard).mock.calls[0][0]).toMatchObject({ cardId: "card-1", optionId: "discard" });
  });

  it("asks first for the number shortcut, and pressing or holding it again changes nothing", async () => {
    const container = await renderApp();
    await press("3", { ctrlKey: true });
    expect(dialog(container)).not.toBeNull();
    await press("3", { ctrlKey: true });
    await press("3", { ctrlKey: true, repeat: true });
    await press("1", { ctrlKey: true });
    expect(dialog(container)).not.toBeNull();
    expect(answerCard).not.toHaveBeenCalled();
  });

  it("asks first from command search", async () => {
    const container = await renderApp();
    await press("k", { ctrlKey: true });
    const input = document.activeElement as HTMLInputElement;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(input, "Discard");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press("Enter");
    expect(dialog(container)).not.toBeNull();
    expect(answerCard).not.toHaveBeenCalled();
  });

  it("ignores a held Enter and the second click of a double click", async () => {
    const container = await renderApp();
    await click(button(container, "Discard"));
    expect(await press("Enter", { repeat: true })).toBe(true);
    await click(button(container, "Discard work"), 2);
    expect(answerCard).not.toHaveBeenCalled();
    expect(dialog(container)).not.toBeNull();
  });

  it.each(["button", "Escape"])("leaves the card and its note as they were on cancel by %s", async (way) => {
    const container = await renderApp();
    const note = container.querySelector<HTMLInputElement>(".card input");
    if (note) {
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(note, "not yet");
        note.dispatchEvent(new Event("input", { bubbles: true }));
      });
    }
    const before = container.querySelector(".card")?.innerHTML;
    await click(button(container, "Discard"));
    if (way === "button") {
      await click(button(container, "Go back"));
    } else {
      await press("Escape");
    }
    expect(dialog(container)).toBeNull();
    expect(container.querySelector(".card")?.innerHTML).toBe(before);
    expect(answerCard).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(button(container, "Discard"));
  });

  it("still lands with one press", async () => {
    await renderApp();
    await press("1", { ctrlKey: true });
    expect(vi.mocked(answerCard).mock.calls[0][0]).toMatchObject({ cardId: "card-1", optionId: "land" });
  });
});
