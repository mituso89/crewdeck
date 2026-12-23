// @vitest-environment jsdom

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, KeyboardView, Snapshot, Task } from "@contract";

import { App } from "./App";
import { HOLD_MS } from "./Shortcuts";
import { answerCard, keyboard, markKeyLearned, markKeyShown, onStoreChanged, snapshot, submitText } from "./ipc";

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
    submitText: vi.fn(),
  };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "style.css"), "utf8");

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
  projects: [{ id: "project-1", name: "crewdeck", repoPath: "/repo", care: "default", workerLocation: "local", crewAgent: "devin", createdAtMs: 0 }],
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

function tipOf(button: Element | null): string[] {
  return [...(button?.querySelectorAll(":scope > .tip > span") ?? [])].map((part) => part.textContent ?? "");
}

beforeEach(() => {
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(submitText).mockResolvedValue({} as Awaited<ReturnType<typeof submitText>>);
  vi.mocked(answerCard).mockResolvedValue({} as Awaited<ReturnType<typeof answerCard>>);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("keyboard shortcuts", () => {
  it("names every icon button and gives its key in the tip", async () => {
    const container = await renderApp();
    expect(tipOf(boardButton(container))).toEqual(["Task board", "Ctrl+B"]);
    expect(tipOf(container.querySelector('button[aria-label="Schedules"]'))).toEqual(["Schedules"]);
    expect(tipOf(container.querySelector('button[aria-label="Settings"]'))).toEqual(["Settings", "Ctrl+,"]);
    expect(tipOf(container.querySelector('button[aria-label="Put card aside"]'))).toEqual(["Put card aside", "Ctrl+D"]);
    expect(tipOf(container.querySelector('button[aria-label="Maximize card"]'))).toEqual(["Maximize card", "Ctrl+I"]);
    for (const icon of container.querySelectorAll("button > svg")) {
      const button = icon.parentElement;
      expect(button?.getAttribute("aria-label")).toBeTruthy();
      expect(tipOf(button)[0]).toBeTruthy();
    }
    expect(container.querySelector('button[aria-label="Tasks"] .k')).toBeNull();
    const choices = [...container.querySelectorAll(".acts .btn")];
    expect(choices.map((button) => button.querySelector(".choice")?.textContent)).toEqual(["2", "1"]);
    expect(choices.map(tipOf)).toEqual([["Ctrl+2"], ["Ctrl+1"]]);
    expect(choices.map((button) => button.getAttribute("aria-keyshortcuts"))).toEqual(["Control+2", "Control+1"]);
  });

  it("hides key names until Ctrl is held, and hides them again on release or when the window loses focus", async () => {
    const style = document.createElement("style");
    style.textContent = css;
    document.head.appendChild(style);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const container = await renderApp();
      const shown = () => getComputedStyle(boardButton(container)?.querySelector(".k") as Element).display;
      const hold = async (key: string, ms: number) => {
        await press(key, { ctrlKey: true });
        act(() => vi.advanceTimersByTime(ms));
      };
      const release = () =>
        act(() => {
          window.dispatchEvent(new KeyboardEvent("keyup", { key: "Control" }));
        });
      expect(shown()).toBe("none");
      await hold("Control", HOLD_MS);
      expect(shown()).not.toBe("none");
      release();
      expect(shown()).toBe("none");
      await hold("Control", HOLD_MS);
      act(() => {
        window.dispatchEvent(new Event("blur"));
      });
      expect(shown()).toBe("none");
      await hold("Control", HOLD_MS - 50);
      await hold("c", HOLD_MS);
      expect(shown()).toBe("none");
      release();
    } finally {
      vi.useRealTimers();
      style.remove();
    }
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
    expect(boardButton(container)?.querySelector(".k")?.textContent).toBe("Ctrl+Shift+O");
    expect(tipOf(boardButton(container))).toEqual(["Task board", "Ctrl+Shift+O"]);
    expect(tipOf(container.querySelector(".acts .btn"))).toEqual([]);
    expect(container.querySelector(".acts .btn .choice")?.textContent).toBe("2");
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
    expect(tip()?.textContent).toContain("Answer with choice 1");
  });

  it("leaves typing keys alone in text fields but keeps the ones that work there", async () => {
    const container = await renderApp();
    const input = container.querySelector<HTMLTextAreaElement>(".input textarea");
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

  describe("key hints while Ctrl is held", () => {
    let style: HTMLStyleElement;

    beforeEach(() => {
      style = document.createElement("style");
      style.textContent = css;
      document.head.appendChild(style);
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    });

    afterEach(() => {
      vi.useRealTimers();
      vi.unstubAllGlobals();
      style.remove();
    });

    const badges = () =>
      [...document.querySelectorAll(".k.hint")]
        .filter((badge) => getComputedStyle(badge).display !== "none")
        .map((badge) => badge.textContent);

    const holdModifier = async (key = "Control") => {
      await press(key, key === "Meta" ? { metaKey: true } : { ctrlKey: true });
      act(() => vi.advanceTimersByTime(HOLD_MS));
    };

    const focus = async (field: HTMLElement | null) => {
      await act(async () => field?.focus());
      expect(document.activeElement).toBe(field);
    };

    const messageBox = (container: HTMLElement) => container.querySelector<HTMLElement>(".input textarea");
    const noteField = (container: HTMLElement) => container.querySelector<HTMLElement>(".reply input");

    it.each([
      ["message box", messageBox],
      ["note field", noteField],
    ])("shows only the keys that act in the %s and brings the others back when focus leaves", async (_, field) => {
      const container = await renderApp();
      await focus(field(container));
      await holdModifier();
      expect(badges().sort()).toEqual(["Ctrl+E", "Ctrl+L"]);
      expect(tipOf(boardButton(container))).toEqual(["Task board", "Ctrl+B"]);
      expect(tipOf(container.querySelector(".acts .btn"))).toEqual(["Ctrl+2"]);
      await act(async () => field(container)?.blur());
      expect(badges()).toEqual(expect.arrayContaining(["Ctrl+B", "Ctrl+D", "Ctrl+I", "Ctrl+,", "Ctrl+E", "Ctrl+L"]));
      await focus(field(container));
      expect(badges().sort()).toEqual(["Ctrl+E", "Ctrl+L"]);
    });

    it("brings all hints back when the focused field is removed while Ctrl is held", async () => {
      const container = await renderApp();
      const field = noteField(container);
      await focus(field);
      await holdModifier();
      expect(badges()).not.toContain("Ctrl+B");
      field?.addEventListener("focusout", (event) => event.stopImmediatePropagation());
      await act(async () => field?.closest(".reply")?.remove());
      await flush();
      expect(document.activeElement).toBe(document.body);
      expect(badges()).toContain("Ctrl+B");
    });

    it("brings all hints back when a click moves focus from the note field into the card's frame", async () => {
      const container = await renderApp();
      await focus(noteField(container));
      await holdModifier();
      await act(async () => {
        container.querySelector<HTMLIFrameElement>(".card-frame")?.focus();
        window.dispatchEvent(new Event("blur"));
      });
      expect(badges()).toEqual(expect.arrayContaining(["Ctrl+B", "Ctrl+D", "Ctrl+I"]));
      act(() => vi.advanceTimersByTime(1));
      expect(document.activeElement).toBe(container.querySelector("article.card"));
      expect(badges()).toContain("Ctrl+B");
    });

    it("follows changed keys", async () => {
      const container = await renderApp({
        bindings: [
          { command: "card.reply", keys: "Mod+J" },
          { command: "board.toggle", keys: "Mod+E" },
        ],
        learned: [],
        shown: [],
      });
      await focus(messageBox(container));
      await holdModifier();
      expect(badges().sort()).toEqual(["Ctrl+J", "Ctrl+L"]);
      await press("e", { ctrlKey: true });
      expect(board(container)).toBeNull();
      await press("j", { ctrlKey: true });
      expect(document.activeElement).toBe(noteField(container));
    });

    it("uses the macOS key names", async () => {
      vi.stubGlobal("navigator", { platform: "MacIntel", userAgent: "" });
      const container = await renderApp();
      await focus(messageBox(container));
      await holdModifier("Meta");
      expect(badges().sort()).toEqual(["Cmd+E", "Cmd+L"]);
      await act(async () => messageBox(container)?.blur());
      expect(badges()).toEqual(expect.arrayContaining(["Cmd+B", "Cmd+D", "Cmd+I"]));
    });

    it("shows no hint behind command search, where only its own key acts", async () => {
      await renderApp();
      await press("k", { ctrlKey: true });
      await holdModifier();
      expect(badges()).toEqual([]);
      await press("l", { ctrlKey: true });
      expect(document.querySelector('[role="dialog"][aria-label="Command search"]')).not.toBeNull();
      await press("k", { ctrlKey: true });
      expect(badges()).toContain("Ctrl+B");
    });
  });

  it("follows a shortcut on Ctrl+Enter without sending the draft", async () => {
    const container = await renderApp({
      bindings: [{ command: "card.choose.1", keys: "Mod+Enter" }],
      learned: [],
      shown: [],
    });
    const field = container.querySelector<HTMLTextAreaElement>(".input textarea")!;
    await act(async () => {
      field.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set?.call(field, "Half a thought");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(await press("Enter", { ctrlKey: true, code: "Enter" })).toBe(true);
    expect(answerCard).toHaveBeenCalledExactlyOnceWith({ cardId: "card-1", optionId: "a", note: null });
    expect(submitText).not.toHaveBeenCalled();
    expect(field.value).toBe("Half a thought");
    await press("Enter", { code: "Enter" });
    expect(submitText).toHaveBeenCalledExactlyOnceWith({ projectId: "project-1", text: "Half a thought" });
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
