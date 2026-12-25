// @vitest-environment jsdom

import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, Snapshot, Task } from "@contract";

import { App } from "./App";
import { onStoreChanged, snapshot } from "./ipc";

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return { ...original, snapshot: vi.fn(), onStoreChanged: vi.fn() };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const css = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "style.css"), "utf8");

const task: Task = {
  id: "task-1",
  projectId: "project-1",
  title: "Add farewell",
  brief: "",
  state: "waiting",
  number: 1,
  createdAtMs: 0,
  updatedAtMs: 0,
};

function card(purpose: Card["purpose"]): Card {
  return {
    id: `card-${purpose}`,
    taskId: task.id,
    title: `A ${purpose}`,
    bodyHtml: "<p>Body</p>",
    shape:
      purpose === "note"
        ? { kind: "note" }
        : {
            kind: "decision",
            options: [
              { id: "land", label: "Land", recommended: true },
              { id: "discard", label: "Discard", recommended: false },
            ],
          },
    purpose,
    createdAtMs: 0,
    resolvedAtMs: null,
  };
}

let root: Root | null = null;
let style: HTMLStyleElement | null = null;

async function renderDeck(purpose: Card["purpose"], exchange: Snapshot["exchange"] = null): Promise<HTMLElement> {
  const snap: Snapshot = {
    lastSeq: 1,
    projects: [{ id: "project-1", name: "demo", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 }],
    tasks: [task],
    taskKeys: [{ taskId: "task-1", key: "DE-1" }],
    openCards: [card(purpose), { ...card(purpose), id: "card-behind" }],
    activity: [],
    exchange,
  };
  vi.mocked(snapshot).mockResolvedValue(snap);
  const container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => {
    root?.render(<App />);
  });
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
  return container;
}

const CARD_TOP = 56;
const CARD_CONTROLS = 207;
const FIVE_LINES = 102;
const FADE = 36;
const PAGER = 40;
const REPLY_ABOVE_BOTTOM = 174;

function setWindowHeight(height: number) {
  if (style) {
    style.textContent = css.replaceAll("100vh", `${height}px`);
  }
}

function pixels(height: string): number {
  expect(height).toMatch(/^[\d.]+px$/);
  return Number.parseFloat(height);
}

function heightOf(container: HTMLElement, selector: string): string {
  const element = container.querySelector(selector);
  if (!element) {
    throw new Error(`no ${selector}`);
  }
  return getComputedStyle(element).height;
}

beforeEach(() => {
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  style = document.createElement("style");
  style.textContent = css;
  document.head.appendChild(style);
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  style?.remove();
  style = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("waiting count", () => {
  it("is the number of cards in the deck on the chip, the dock and the pager", async () => {
    const container = await renderDeck("note");
    expect(container.querySelector(".chip")?.textContent).toContain("2 waiting");
    expect(container.querySelector('button[aria-label="Tasks"]')?.textContent).toContain("2 waiting");
    expect(container.querySelector(".pager")?.textContent).toContain("1 / 2");
    await act(async () => {
      container
        .querySelector('button[aria-label="Put card aside"]')
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(container.querySelector(".chip")?.textContent).toContain("1 waiting");
    expect(container.querySelector('button[aria-label="Tasks"]')?.textContent).toContain("1 waiting");
    expect(container.querySelector(".pager")?.textContent).toContain("1 / 1");
  });
});

describe("card height in the stack", () => {
  it.each(
    (["note", "decision", "merge", "permission"] as const).flatMap((purpose) =>
      [640, 900].map((height) => ({ purpose, height })),
    ),
  )("shows five clear lines of a $purpose card and leaves room for the last reply in a $height px window", async ({ purpose, height }) => {
    setWindowHeight(height);
    const container = await renderDeck(purpose);
    const cardHeight = pixels(heightOf(container, ".card"));
    expect(cardHeight).toBeGreaterThanOrEqual(CARD_CONTROLS + FIVE_LINES + FADE);
    expect(CARD_TOP + cardHeight + PAGER).toBeLessThanOrEqual(height - REPLY_ABOVE_BOTTOM);
    expect(heightOf(container, ".stack-layer")).toBe(`${cardHeight}px`);
  });

  it.each(["note", "decision", "merge", "permission"] as const)(
    "shows a reply that arrives while a %s card is open",
    async (purpose) => {
      const pending = {
        messageId: "message-1",
        projectId: "project-1",
        text: "Which one do you suggest?",
        sentAtMs: Date.now() - 2_000,
        handledAtMs: null,
        reply: null,
      };
      const container = await renderDeck(purpose, pending);
      expect(container.querySelector(".exchange")?.textContent).toBe("Sent to demoWhich one do you suggest?");
      const before = await snapshot();
      vi.mocked(snapshot).mockResolvedValue({
        ...before,
        lastSeq: 2,
        exchange: { ...pending, handledAtMs: Date.now(), reply: "The first one." },
      });
      const notify = vi.mocked(onStoreChanged).mock.calls[0][0];
      await act(async () => {
        notify({ lastSeq: 2 });
        await Promise.resolve();
        await Promise.resolve();
      });
      expect(container.querySelector(".card")).not.toBeNull();
      expect(container.querySelector(".exchange")?.textContent).toContain("Which one do you suggest?");
      expect(container.querySelector(".exchange-reply")?.textContent).toBe("The first one.");
      expect(container.querySelector(".figure-dim")?.classList.contains("covered")).toBe(true);
    },
  );

  it("lets a maximized merge card fill the window", async () => {
    const container = await renderDeck("merge");
    await act(async () => {
      container
        .querySelector('button[aria-label="Maximize card"]')
        ?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    });
    expect(container.querySelector(".stack")?.className).toBe("stack maximized");
    expect(heightOf(container, ".card")).toBe("auto");
  });
});
