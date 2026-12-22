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
    projects: [{ id: "project-1", name: "demo", repoPath: "/repo", care: "default", workerLocation: "local", crewAgent: "devin", createdAtMs: 0 }],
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
const SEVEN_LINES = 143;
const FADE = 36;
const PAGER = 40;
const ONE_LINE_ABOVE_BOTTOM = 151;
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
    (["decision", "merge", "permission"] as const).flatMap((purpose) =>
      [640, 900].map((height) => ({ purpose, height })),
    ),
  )("shows seven lines of a $purpose card above the pager in a $height px window", async ({ purpose, height }) => {
    setWindowHeight(height);
    const container = await renderDeck(purpose);
    const cardHeight = pixels(heightOf(container, ".card"));
    expect(cardHeight).toBeGreaterThanOrEqual(CARD_CONTROLS + SEVEN_LINES + FADE);
    expect(CARD_TOP + cardHeight + PAGER).toBeLessThanOrEqual(height - ONE_LINE_ABOVE_BOTTOM);
    expect(heightOf(container, ".stack-layer")).toBe(`${cardHeight}px`);
  });

  it("grows a note card but leaves room for the last reply", async () => {
    setWindowHeight(640);
    const container = await renderDeck("note");
    const cardHeight = pixels(heightOf(container, ".card"));
    expect(cardHeight).toBeGreaterThan(256);
    expect(CARD_TOP + cardHeight + PAGER).toBeLessThanOrEqual(640 - REPLY_ABOVE_BOTTOM);
  });

  it("shows the last reply beside a note but not beside a decision, and hides the ring behind both", async () => {
    const exchange = {
      messageId: "message-1",
      projectId: "project-1",
      text: "How is it going?",
      sentAtMs: Date.now() - 2_000,
      handledAtMs: Date.now() - 1_000,
      reply: "Nearly done.",
    };
    const beside = await renderDeck("note", exchange);
    expect(beside.querySelector(".exchange")?.textContent).toContain("Nearly done.");
    expect(beside.querySelector(".figure-dim")?.classList.contains("covered")).toBe(true);
    act(() => root?.unmount());
    const without = await renderDeck("decision", exchange);
    expect(without.querySelector(".exchange")).toBeNull();
    expect(without.querySelector(".figure-dim")?.classList.contains("covered")).toBe(true);
  });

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
