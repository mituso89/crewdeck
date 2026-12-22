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

async function renderDeck(purpose: Card["purpose"]): Promise<HTMLElement> {
  const snap: Snapshot = {
    lastSeq: 1,
    projects: [{ id: "project-1", name: "demo", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", crewAgent: "devin", createdAtMs: 0 }],
    tasks: [task],
    taskKeys: [{ taskId: "task-1", key: "DE-1" }],
    openCards: [card(purpose), { ...card(purpose), id: "card-behind" }],
    activity: [],
    exchange: null,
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

const CARD_TOP = 92;
const CARD_CONTROLS = 207;
const REPORTED_BODY = 208;
const REPORTED_FACTS = 98;
const FADE = 16;
const PAGER = 42;
const EXCHANGE_ABOVE_BOTTOM = 173;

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

describe("card height in the stack", () => {
  it.each([
    { height: 800, shown: REPORTED_BODY },
    { height: 640, shown: REPORTED_FACTS },
  ])("shows $shown px of merge card body above the pager in a $height px window", async ({ height, shown }) => {
    setWindowHeight(height);
    const container = await renderDeck("merge");
    const cardHeight = pixels(heightOf(container, ".card"));
    expect(cardHeight).toBeGreaterThanOrEqual(CARD_CONTROLS + shown + FADE);
    expect(CARD_TOP + cardHeight + PAGER).toBeLessThanOrEqual(height - EXCHANGE_ABOVE_BOTTOM);
    expect(heightOf(container, ".stack-layer")).toBe(`${cardHeight}px`);
  });

  it.each(["decision", "note"] as const)("keeps a %s card at its usual height", async (purpose) => {
    const container = await renderDeck(purpose);
    expect(heightOf(container, ".card")).toBe("256px");
    expect(heightOf(container, ".stack-layer")).toBe("256px");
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
