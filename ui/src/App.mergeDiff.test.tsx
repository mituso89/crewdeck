// @vitest-environment jsdom

import { invoke } from "@tauri-apps/api/core";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Card, Snapshot, Task } from "@contract";

import { App } from "./App";
import { answerCard, mergeFileDiff, mergeFiles, mergeReview, onStoreChanged, snapshot } from "./ipc";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

vi.mock("./ipc", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./ipc")>()),
  snapshot: vi.fn(),
  onStoreChanged: vi.fn(),
  answerCard: vi.fn(),
  mergeReview: vi.fn(),
  mergeFiles: vi.fn(),
  mergeFileDiff: vi.fn(),
}));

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
      { id: "discard", label: "Discard", recommended: false },
    ],
  },
  purpose: "merge",
  createdAtMs: 0,
};

const snap: Snapshot = {
  lastSeq: 1,
  projects: [
    {
      id: "project-1",
      name: "crewdeck",
      repoPath: "/repo",
      care: "default",
      workerLocation: "local",
finishMode: "land", shareCards: false,
      crewAgent: "devin",
      createdAtMs: 0,
    },
  ],
  tasks: [task],
  taskKeys: [{ taskId: "task-1", key: "CR-4" }],
  openCards: [mergeCard],
  activity: [],
  exchange: null,
};

let root: Root;
let container: HTMLElement;

function find(selector: string): HTMLElement {
  const found = container.querySelector<HTMLElement>(selector);
  if (!found) {
    throw new Error(`nothing matches ${selector}`);
  }
  return found;
}

async function flush() {
  await act(async () => {
    for (let turn = 0; turn < 6; turn += 1) {
      await Promise.resolve();
    }
  });
}

async function click(selector: string) {
  await act(async () => find(selector).click());
  await flush();
}

async function escape() {
  await act(async () => {
    (document.activeElement ?? document.body).dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
    );
  });
}

const diffOpen = () => container.querySelector(".diff") !== null;
const large = () => container.querySelector(".card.maximized") !== null;

beforeEach(async () => {
  vi.mocked(invoke).mockRejectedValue(new Error("unavailable"));
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(mergeReview).mockResolvedValue({
    head: "head",
    reviewed: true,
    findings: [{ file: "a.rs", line: 1, note: "a thing" }],
  });
  vi.mocked(mergeFiles).mockResolvedValue({
    total: 1,
    added: 1,
    removed: 0,
    secrets: 0,
    files: [{ index: 0, path: "a.rs", change: "modified", binary: false, added: 1, removed: 0, secret: false }],
  });
  vi.mocked(mergeFileDiff).mockResolvedValue({
    shownLines: 1,
    totalLines: 1,
    lines: [{ kind: "added", text: "new", cutCharacters: 0 }],
  });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(<App />));
  await flush();
  await click(".change-open");
  await click('[data-file="0"]');
});

afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("Escape while a diff is open", () => {
  it.each([
    ["the diff", ".diff-body"],
    ["the diff header", ".diff-head button"],
    ["the findings", ".change-findings"],
    ["the side of the card", ".change-side"],
    ["the file list", '[data-file="0"]'],
    ["the card itself", "article.card"],
    ["the note field", ".reply input"],
    ["a choice", '[data-option="land"]'],
  ])("closes the diff first and then shrinks the card, from %s", async (_, selector) => {
    act(() => find(selector).focus());
    expect(document.activeElement).toBe(find(selector));
    await escape();
    expect(diffOpen()).toBe(false);
    expect(large()).toBe(true);
    await escape();
    expect(large()).toBe(false);
  });

  it("leaves focus in the note field", async () => {
    act(() => find(".reply input").focus());
    await escape();
    expect(document.activeElement).toBe(find(".reply input"));
  });

  it("goes back from the Discard question before closing the diff", async () => {
    await click('[data-option="discard"]');
    expect(container.querySelector('[role="alertdialog"]')).not.toBeNull();
    await escape();
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    expect(diffOpen()).toBe(true);
    await escape();
    expect(diffOpen()).toBe(false);
    expect(large()).toBe(true);
    await escape();
    expect(large()).toBe(false);
    expect(answerCard).not.toHaveBeenCalled();
  });

  it("closes only the command search while it is open", async () => {
    await act(async () => {
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
    });
    expect(container.querySelector(".search")).not.toBeNull();
    await escape();
    expect(container.querySelector(".search")).toBeNull();
    expect(diffOpen()).toBe(true);
  });
});
