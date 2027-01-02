// @vitest-environment jsdom

import { invoke } from "@tauri-apps/api/core";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { MovedTask, MovePreview, MoveResult, Snapshot, Task, TaskRecord } from "@contract";

import { App } from "./App";
import {
  movedTasks,
  movePreview,
  moveTask,
  onStoreChanged,
  openMovedTask,
  snapshot,
  taskRecord,
} from "./ipc";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

vi.mock("./ipc", async (importOriginal) => {
  const original = await importOriginal<typeof import("./ipc")>();
  return {
    ...original,
    snapshot: vi.fn(),
    onStoreChanged: vi.fn(),
    taskRecord: vi.fn(),
    movePreview: vi.fn(),
    moveTask: vi.fn(),
    movedTasks: vi.fn(),
    openMovedTask: vi.fn(),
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
  projects: [{ id: "project-1", name: "demo", repoPath: "/repo", care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "claude", createdAtMs: 0 }],
  tasks: [task],
  taskKeys: [{ taskId: "task-1", key: "DE-4" }],
  openCards: [],
  activity: [],
  exchange: null,
};

const record: TaskRecord = {
  task,
  cards: [],
  events: [],
  sessions: [
    {
      id: "s1",
      taskId: "task-1",
      agent: "claude",
      model: "opus",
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

const preview: MovePreview = {
  version: "tree-1",
  github: { repo: "acme/demo", visibility: "public", reference: "refs/crewdeck/moved/task-1" },
  base: "main",
  title: "Fix sync after sleep",
  brief: "Sync must survive sleep.",
  report: "Half of it works",
  answers: [{ question: "Which store?", answer: "SQLite", note: "keep it small" }],
  commits: ["fix(sync): wake up\n\nTested on two laptops."],
  files: ["src/sync.rs"],
  earlierFiles: ["customers.csv"],
  unfinished: true,
  attachments: [{ name: "notes.txt", sizeBytes: 1200 }],
  leftOut: [{ name: "keys.txt", reason: "it seems to hold a key or token" }],
  ignoredFiles: true,
};

const waiting: MovedTask = {
  id: "far-1",
  projectId: "project-1",
  repo: "acme/demo",
  base: "main",
  sentAtMs: Date.now(),
  key: "DE-9",
  title: "Write the parser",
  brief: "Parse it all.",
  report: "Grammar done",
  answers: [],
  unfinished: true,
  attachments: [],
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

function button(container: HTMLElement, label: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (candidate) => candidate.textContent?.trim() === label || candidate.getAttribute("aria-label") === label,
  );
}

async function press(container: HTMLElement, label: string) {
  const found = button(container, label);
  if (!found) {
    throw new Error(`no button ${label}`);
  }
  await act(async () => {
    found.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
  await flush();
}

async function openRecordOfTask(container: HTMLElement) {
  await press(container, "Task board");
  const row = container.querySelector<HTMLButtonElement>(".board-row .row-open");
  await act(async () => {
    row?.dispatchEvent(new MouseEvent("click", { bubbles: true }));
  });
  await flush();
}

beforeEach(() => {
  vi.mocked(invoke).mockRejectedValue(new Error("unavailable"));
  vi.mocked(snapshot).mockResolvedValue(snap);
  vi.mocked(onStoreChanged).mockResolvedValue(() => {});
  vi.mocked(taskRecord).mockResolvedValue(record);
  vi.mocked(movePreview).mockResolvedValue({ kind: "ready", preview });
  vi.mocked(moveTask).mockResolvedValue({ kind: "moved", task: { ...task, state: "done" } });
  vi.mocked(movedTasks).mockResolvedValue({ tasks: [waiting], problems: [] });
});

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("moving a task away", () => {
  it("shows everything that is sent and moves only after the second press", async () => {
    const container = await renderApp();
    await openRecordOfTask(container);
    await press(container, "Move to a computer");

    const text = container.querySelector(".record-body.move")?.textContent ?? "";
    for (const part of [
      "Nothing has been sent yet",
      "acme/demo",
      "Public: everyone on the internet can read what you send.",
      "refs/crewdeck/moved/task-1",
      "Sync must survive sleep.",
      "Half of it works",
      "Which store?: SQLite (keep it small)",
      "fix(sync): wake up\n\nTested on two laptops.",
      "Moving stops the crewmate, sends the following to GitHub",
      "Edits that are not committed are sent too",
      "src/sync.rs",
      "earlier commits hold them, so they are sent too.customers.csv",
      "notes.txt (1 KB)",
      "keys.txt: it seems to hold a key or token",
      "They are deleted with the folder when the task moves.",
    ]) {
      expect(text).toContain(part);
    }
    expect(moveTask).not.toHaveBeenCalled();

    await press(container, "Move to GitHub");

    expect(moveTask).toHaveBeenCalledWith({ taskId: "task-1", version: "tree-1" });
    expect(container.querySelector(".receipt")?.textContent).toContain("DE-4 is waiting on GitHub");
  });

  it("goes back to the record without sending", async () => {
    const container = await renderApp();
    await openRecordOfTask(container);
    await press(container, "Move to a computer");
    await press(container, "Not now");

    expect(button(container, "Move to a computer")).toBeDefined();
    expect(moveTask).not.toHaveBeenCalled();
  });

  it("shows the changed work after the press and sends only what was read last", async () => {
    const newer = { ...preview, version: "tree-2", files: ["src/late.rs"] };
    vi.mocked(moveTask).mockResolvedValueOnce({ kind: "changed", preview: newer });
    const container = await renderApp();
    await openRecordOfTask(container);
    await press(container, "Move to a computer");
    await press(container, "Move to GitHub");

    const notice = container.querySelector('[role="alert"]')?.textContent;
    expect(notice).toContain("Nothing was sent, and the crewmate is now stopped.");
    const text = container.querySelector(".record-body.move")?.textContent;
    expect(text).toContain("src/late.rs");
    expect(text).toContain("it stays stopped if you press Not now");
    expect(container.querySelector(".receipt")?.textContent ?? "").not.toContain("waiting on GitHub");

    await press(container, "Move to GitHub");

    expect(moveTask).toHaveBeenLastCalledWith({ taskId: "task-1", version: "tree-2" });
    expect(container.querySelector(".receipt")?.textContent).toContain("DE-4 is waiting on GitHub");
  });

  it("tells a result that sent nothing after the record was closed", async () => {
    const outcomes: [() => Promise<MoveResult>, string][] = [
      [() => Promise.resolve({ kind: "changed", preview }), "Nothing was sent, and the crewmate is now stopped."],
      [() => Promise.reject(new Error("it stays locked here")), "it stays locked here"],
    ];
    for (const [outcome, expected] of outcomes) {
      let finish = () => {};
      vi.mocked(moveTask).mockImplementationOnce(
        () => new Promise((resolve, reject) => (finish = () => void outcome().then(resolve, reject))),
      );
      const container = await renderApp();
      await openRecordOfTask(container);
      await press(container, "Move to a computer");
      await press(container, "Move to GitHub");
      await press(container, "Close task record");
      expect(container.querySelector(".receipt.error")).toBeNull();

      finish();
      await flush();

      const told = container.querySelector(".receipt.error")?.textContent;
      expect(told).toContain("DE-4: ");
      expect(told).toContain(expected);
      act(() => root?.unmount());
      container.remove();
    }
  });

  it("says that the crewmate is already stopped when an earlier press stopped it", async () => {
    vi.mocked(taskRecord).mockResolvedValue({
      ...record,
      sessions: [{ ...record.sessions[0], state: "closed" }],
    });
    const container = await renderApp();
    await openRecordOfTask(container);
    await press(container, "Move to a computer");

    const text = container.querySelector(".record-body.move")?.textContent;
    expect(text).toContain("The crewmate is stopped, and it stays stopped if you press Not now");
    expect(text).not.toContain("Moving stops the crewmate");
  });

  it("shows a refusal and asks for a fresh look", async () => {
    vi.mocked(moveTask).mockRejectedValue(new Error("the task changed after you looked"));
    const container = await renderApp();
    await openRecordOfTask(container);
    await press(container, "Move to a computer");
    await press(container, "Move to GitHub");

    expect(container.querySelector('[role="alert"]')?.textContent).toBe("the task changed after you looked");
    expect(button(container, "Move to GitHub")).toBeUndefined();
    expect(container.querySelector(".receipt.error")).toBeNull();

    await press(container, "Look again");

    expect(movePreview).toHaveBeenCalledTimes(2);
    expect(button(container, "Move to GitHub")).toBeDefined();
  });

  it("finishes a move that had already reached GitHub", async () => {
    vi.mocked(movePreview).mockResolvedValue({ kind: "sent", repo: "acme/demo" });
    const container = await renderApp();
    await openRecordOfTask(container);
    await press(container, "Move to a computer");
    await press(container, "Finish the move");

    expect(moveTask).toHaveBeenCalledWith({ taskId: "task-1", version: null });
  });

  it("has no Move button before a crewmate started or after the task ended", async () => {
    vi.mocked(taskRecord).mockResolvedValue({ ...record, sessions: [] });
    const container = await renderApp();
    await openRecordOfTask(container);
    expect(button(container, "Mark done")).toBeDefined();
    expect(button(container, "Move to a computer")).toBeUndefined();
  });

  it("tells where a moved task went", async () => {
    vi.mocked(taskRecord).mockResolvedValue({
      ...record,
      task: { ...task, state: "done" },
      events: [
        { seq: 1, taskId: "task-1", atMs: 0, kind: { type: "movedAway", repo: "acme/demo", keptRef: "refs/crewdeck/kept/task-1" } },
      ],
    });
    const container = await renderApp();
    await openRecordOfTask(container);
    const text = container.querySelector(".record-body")?.textContent;
    expect(text).toContain("Sent to acme/demo. The work is also kept here at refs/crewdeck/kept/task-1.");
    expect(button(container, "Move to a computer")).toBeUndefined();
  });
});

describe("opening a moved task", () => {
  it("lists the waiting tasks from the task board and opens one", async () => {
    const opened: Task = { ...task, id: "task-2", title: "Write the parser", number: 5, state: "queued" };
    vi.mocked(openMovedTask).mockImplementation(() => {
      vi.mocked(snapshot).mockResolvedValue({
        ...snap,
        tasks: [task, opened],
        taskKeys: [...snap.taskKeys, { taskId: "task-2", key: "DE-5" }],
      });
      vi.mocked(taskRecord).mockResolvedValue({
        ...record,
        task: opened,
        sessions: [],
        events: [
          {
            seq: 2,
            taskId: "task-2",
            atMs: 0,
            kind: {
              type: "movedHere",
              moved: {
                saved: { fromTaskId: "far-1", base: "main", head: "a", start: "b" },
                key: "DE-9",
                report: "Grammar done",
                answers: [{ question: "Which style?", answer: "Small" }],
              },
            },
          },
        ],
      });
      return Promise.resolve({ task: opened, created: true });
    });
    const container = await renderApp();
    await press(container, "Task board");
    await press(container, "Moved tasks");

    const row = container.querySelector('[role="listitem"][aria-label="Write the parser"]')?.textContent ?? "";
    expect(row).toContain("Was DE-9 on the other computer");
    expect(row).toContain("Includes edits that were never committed or reviewed.");
    expect(row).toContain("Grammar done");

    await press(container, "Open Write the parser here");

    expect(openMovedTask).toHaveBeenCalledWith({ projectId: "project-1", id: "far-1" });
    const text = container.querySelector(".record-body")?.textContent ?? "";
    expect(text).toContain("It was DE-9 on another computer");
    expect(text).toContain("Grammar done");
    expect(text).toContain("Which style?: Small");
    expect(container.querySelector(".receipt")?.textContent).toBe("DE-5 goes on with the moved work");
  });

  it("shows why a task could not be opened on its own row", async () => {
    vi.mocked(openMovedTask).mockRejectedValue(new Error("pull `main` here first, then try again"));
    const container = await renderApp();
    await press(container, "Task board");
    await press(container, "Moved tasks");
    await press(container, "Open Write the parser here");

    const row = container.querySelector('[role="listitem"][aria-label="Write the parser"]');
    expect(row?.querySelector('[role="alert"]')?.textContent).toBe("pull `main` here first, then try again");
    expect(button(container, "Open Write the parser here")?.disabled).toBe(false);
  });

  it("tells why a task could not be opened after the list was closed", async () => {
    let fail = () => {};
    vi.mocked(openMovedTask).mockImplementation(
      () => new Promise((_, reject) => (fail = () => reject(new Error("pull `main` here first")))),
    );
    const container = await renderApp();
    await press(container, "Task board");
    await press(container, "Moved tasks");
    await press(container, "Open Write the parser here");
    await press(container, "Close moved tasks");

    fail();
    await flush();

    expect(container.querySelector(".receipt.error")?.textContent).toBe("Write the parser: pull `main` here first");
  });

  it("says when nothing waits, names projects that could not be asked, and checks again", async () => {
    vi.mocked(movedTasks).mockResolvedValue({
      tasks: [],
      problems: [{ projectId: "project-1", message: "GitHub did not answer" }],
    });
    const container = await renderApp();
    await press(container, "Task board");
    await press(container, "Moved tasks");
    const dialog = container.querySelector('[role="dialog"][aria-label="Moved tasks"]');
    expect(dialog?.textContent).toContain("No moved tasks are waiting.");
    expect(dialog?.querySelector('[role="alert"]')?.textContent).toBe("demo: GitHub did not answer");

    await press(container, "Check again");
    expect(movedTasks).toHaveBeenCalledTimes(2);
  });
});
