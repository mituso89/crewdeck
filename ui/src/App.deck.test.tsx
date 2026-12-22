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
    projects: [{ id: "project-1", name: "demo", repoPath: "/repo", care: "default", createdAtMs: 0 }],
    tasks: [task],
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
  it("gives a merge card and the cards behind it the free height of the window", async () => {
    const container = await renderDeck("merge");
    expect(heightOf(container, ".card")).toBe(`${window.innerHeight - 330}px`);
    expect(heightOf(container, ".stack-layer")).toBe(`${window.innerHeight - 330}px`);
  });

  it.each(["decision", "permission", "note"] as const)("keeps a %s card at its usual height", async (purpose) => {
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
