// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  ComputerMoveResult,
  ComputerMoveView,
  MovePreview,
  MoveTarget,
  OtherComputer,
  Project,
  Snapshot,
  Task,
  TaskEvent,
  TaskRecord,
} from "@contract";

import { App } from "./App";
import { answering } from "./testCore";

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  handlers: new Map<string, (event: { payload: unknown }) => void>(),
}));

vi.mock("@tauri-apps/api/core", () => ({ invoke: tauri.invoke }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (name: string, handler: (event: { payload: unknown }) => void) => {
    tauri.handlers.set(name, handler);
    return Promise.resolve(() => {});
  },
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function project(id: string, name: string): Project {
  return { id, name, repoPath: `/repos/${name}`, care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 };
}

function task(id: string, projectId: string, number: number): Task {
  return { id, projectId, title: `Title of ${id}`, brief: "do it", state: "running", number, createdAtMs: 0, updatedAtMs: 0 };
}

function snapshotOf(own: Project, ownTask: Task, key: string): Snapshot {
  return {
    lastSeq: 1,
    projects: [own],
    tasks: [ownTask],
    taskKeys: [{ taskId: ownTask.id, key }],
    openCards: [],
    activity: [],
    exchange: null,
  };
}

const here = snapshotOf(project("p-here", "harbor"), task("t-here", "p-here", 4), "HA-4");
const mini: OtherComputer = {
  id: "c-mini",
  name: "mac-mini",
  reachable: true,
  takenOver: false,
  seenAtMs: 1,
  snapshot: snapshotOf(project("p-mini", "harbor"), task("t-mini", "p-mini", 7), "HA-7"),
};
const dell: OtherComputer = {
  id: "c-dell",
  name: "dell",
  reachable: false,
  takenOver: false,
  seenAtMs: new Date(2027, 0, 1, 14, 5).getTime(),
  snapshot: { ...here, projects: [], tasks: [], taskKeys: [] },
};

const preview: MovePreview = {
  version: "tree-1",
  github: null,
  base: "main",
  title: "Title of t-here",
  brief: "do it",
  report: null,
  answers: [],
  commits: ["fix(sync): wake up"],
  files: ["src/sync.rs"],
  earlierFiles: [],
  unfinished: false,
  attachments: [],
  leftOut: [],
  ignoredFiles: false,
};
const place = { projectId: "p-mini", name: "harbor", path: "/srv/harbor", problem: null };
const other = { projectId: "p-copy", name: "harbor-copy", path: "/srv/copy", problem: null };
const ready: ComputerMoveView = { kind: "ready", preview, places: [place] };

let root: Root;
let container: HTMLElement;
let computers: OtherComputer[];
let events: TaskEvent[];
let look: () => Promise<ComputerMoveView>;
let move: () => Promise<ComputerMoveResult>;
let calls: { name: string; sent: unknown }[];

function started(to: MoveTarget | null): TaskEvent {
  const start = { base: "main", head: "a", start: "a", commit: "c", to };
  return { seq: 1, taskId: "t-here", atMs: 0, kind: { type: "moveStarted", start } };
}

function recordOf(taskId: string): TaskRecord {
  const own = [here, mini.snapshot].flatMap(({ tasks }) => tasks).find(({ id }) => id === taskId) as Task;
  return {
    task: own,
    cards: [],
    events,
    sessions: [
      { id: "s1", taskId, agent: "claude", model: "opus", acpSessionId: "acp", state: "active", role: "builder", workerLocation: "local", createdAtMs: 0 },
    ],
    messages: [],
    startedAgainAs: [],
  };
}

const answer = answering((name: string, input: Record<string, unknown>) => {
  calls.push({ name, sent: input });
  switch (name) {
    case "snapshot":
      return { ...here };
    case "taskRecord":
      return recordOf(input.taskId as string);
    case "request_on_computer": {
      const command = input.command as { kind: string; input: { taskId: string } };
      return { kind: "taskRecord", value: recordOf(command.input.taskId) };
    }
    case "movePreview":
      return { kind: "sent", repo: "acme/demo" };
    case "other_computers":
      return computers;
    case "look_at_move":
      return look();
    case "move_to_computer":
      return move();
    case "keep_moving_task":
      events = [];
      return null;
    default:
      throw new Error("unavailable");
  }
});

async function flush() {
  await act(async () => {
    for (let turn = 0; turn < 12; turn += 1) {
      await Promise.resolve();
    }
  });
}

function button(label: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (candidate) =>
      candidate.textContent?.trim() === label ||
      candidate.getAttribute("aria-label") === label ||
      candidate.querySelector(".move-choice-title")?.textContent === label,
  );
}

async function press(label: string) {
  const found = button(label);
  if (!found) {
    throw new Error(`no button ${label}`);
  }
  await act(async () => found.dispatchEvent(new MouseEvent("click", { bubbles: true })));
  await flush();
}

async function openMoveOf(title: string) {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await act(async () => root.render(<App />));
  await flush();
  await press("Task board");
  const row = [...container.querySelectorAll<HTMLButtonElement>(".board-row .row-open")].find((found) =>
    found.textContent?.includes(title),
  );
  await act(async () => row?.dispatchEvent(new MouseEvent("click", { bubbles: true })));
  await flush();
  await press("Move to a computer");
}

async function copyWaitsFor(taskId: string | null) {
  await act(async () => tauri.handlers.get("move-waits-for-copy")?.({ payload: { taskId } }));
}

const sentTo = (name: string) => calls.filter((call) => call.name === name).map(({ sent }) => sent);
const panel = () => container.querySelector(".record-body.move")?.textContent ?? "";

beforeEach(() => {
  computers = [mini, dell];
  events = [];
  calls = [];
  look = () => Promise.resolve(ready);
  move = () => Promise.resolve({ kind: "moved", computer: "mac-mini", key: "HA-8" });
  tauri.invoke.mockImplementation(answer);
});

afterEach(() => {
  act(() => root.unmount());
  document.body.innerHTML = "";
  vi.clearAllMocks();
});

describe("moving a task straight to a computer", () => {
  it("lets you pick a computer, shows what is sent, and moves after the second press", async () => {
    await openMoveOf("t-here");

    expect(button("mac-mini")?.disabled).toBe(false);
    expect(button("dell")?.disabled).toBe(true);
    expect(button("dell")?.textContent).toContain("Out of reach since");
    expect(button("Through GitHub")?.disabled).toBe(false);
    expect(button("This computer")).toBeUndefined();
    expect(sentTo("look_at_move")).toEqual([]);

    await press("mac-mini");

    expect(sentTo("look_at_move")).toEqual([{ route: { taskId: "t-here", from: null, to: "c-mini" } }]);
    for (const part of [
      "Moving stops the crewmate, sends the following to mac-mini and closes the task on this computer.",
      "It goes on there by itself, with a new number.",
      "harbor (/srv/harbor)",
      "fix(sync): wake up",
    ]) {
      expect(panel()).toContain(part);
    }
    expect(panel()).not.toContain("Stored as");
    expect(sentTo("move_to_computer")).toEqual([]);

    await press("Move to mac-mini");

    expect(sentTo("move_to_computer")).toEqual([
      { input: { route: { taskId: "t-here", from: null, to: "c-mini" }, version: "tree-1", projectId: "p-mini" } },
    ]);
    expect(container.querySelector(".receipt")?.textContent).toContain("HA-4 goes on at mac-mini, where it is HA-8");
  });

  it("says that the copy is waited for only while this task waits for it", async () => {
    let arrive: (result: ComputerMoveResult) => void = () => {};
    move = () => new Promise((resolve) => (arrive = resolve));
    await openMoveOf("t-here");
    await press("mac-mini");
    await press("Move to mac-mini");
    expect(button("Moving…")?.disabled).toBe(true);

    await copyWaitsFor("t-mini");
    expect(button("Moving…")).toBeDefined();
    await copyWaitsFor("t-here");
    expect(button("Making sure the copy has it…")?.disabled).toBe(true);
    await copyWaitsFor(null);
    expect(button("Moving…")).toBeDefined();

    await act(async () => arrive({ kind: "moved", computer: "mac-mini", key: "HA-8" }));
    await flush();
    expect(container.querySelector(".receipt")?.textContent).toContain("HA-4 goes on at mac-mini");
  });

  it("says that the copy is waited for while an unfinished move is looked at", async () => {
    events = [started({ window: "w", computerId: "c-mini", name: "mac-mini" })];
    look = () => new Promise(() => {});
    await openMoveOf("t-here");
    expect(panel()).toBe("Looking at what would be sent…");
    await copyWaitsFor("t-here");
    expect(panel()).toBe("Making sure the copy has it…");
  });

  it("moves a task of another computer here and never offers its own computer", async () => {
    await openMoveOf("t-mini");

    expect(button("mac-mini")).toBeUndefined();
    await press("This computer");

    expect(sentTo("look_at_move")).toEqual([{ route: { taskId: "t-mini", from: "c-mini", to: null } }]);
    expect(panel()).toContain("sends the following to this computer and closes the task on mac-mini.");
    expect(panel()).toContain("It goes on here by itself, with a new number.");
    expect(panel()).toContain("Project here");
  });

  it("does not offer work that this computer took over as a place to move to", async () => {
    computers = [mini, { ...dell, reachable: true, takenOver: true, name: "dell (taken over)" }];
    await openMoveOf("t-here");

    expect(button("mac-mini")).toBeDefined();
    expect(panel()).not.toContain("dell");
  });

  it("names the computer that keeps the task when it is not this one", async () => {
    events = [started({ window: "w", computerId: null, name: "laptop" })];
    look = () => Promise.reject(new Error("mac-mini is out of reach"));
    await openMoveOf("t-mini");
    await press("Keep it on mac-mini");

    expect(sentTo("keep_moving_task")).toEqual([{ route: { taskId: "t-mini", from: "c-mini", to: null } }]);
    expect(container.querySelector(".receipt")?.textContent).toContain("is open again on mac-mini");
  });

  it("names the recorded computer when a move that another window started cannot be finished here", async () => {
    events = [started({ window: "w-laptop", computerId: null, name: "laptop" })];
    look = () => Promise.reject(new Error("Finish the move there."));
    for (const title of ["t-here", "t-mini"]) {
      await openMoveOf(title);

      expect(panel()).toContain("look on laptop if you can");
      expect(panel()).not.toContain("look on this computer");
      act(() => root.unmount());
      container.remove();
    }
  });

  it("calls the target this computer once crewdeck found that an unfinished move comes here", async () => {
    events = [started({ window: "w", computerId: null, name: "laptop" })];
    await openMoveOf("t-mini");

    expect(panel()).toContain("sends the following to this computer and closes the task on mac-mini.");
    expect(panel()).toContain("It goes on here by itself");
    expect(button("Move to this computer")).toBeDefined();
  });

  it("keeps the GitHub way as one of the choices, and as the only one without other computers", async () => {
    await openMoveOf("t-here");
    await press("Through GitHub");
    expect(panel()).toContain("This task already reached acme/demo");
    act(() => root.unmount());
    container.remove();

    computers = [];
    await openMoveOf("t-here");
    expect(panel()).toContain("This task already reached acme/demo");
  });

  it("asks which project takes the task when several fit", async () => {
    look = () => Promise.resolve({ kind: "ready", preview, places: [place, other] });
    await openMoveOf("t-here");
    await press("mac-mini");

    const select = container.querySelector<HTMLSelectElement>('[aria-label="Project that takes the task"]');
    expect(select?.value).toBe("p-mini");
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set?.call(select, "p-copy");
      select?.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await press("Move to mac-mini");

    expect(sentTo("move_to_computer")[0]).toMatchObject({ input: { projectId: "p-copy" } });
  });

  it("does not offer to move when no project there can take the task", async () => {
    const behind = { ...place, problem: "pull `main` here first, then try again" };
    for (const [places, expected] of [
      [[], "No project there has the commits that this work starts from."],
      [[behind], "harbor (/srv/harbor): pull `main` here first, then try again"],
    ] as const) {
      look = () => Promise.resolve({ kind: "ready", preview, places: [...places] });
      await openMoveOf("t-here");
      await press("mac-mini");
      expect(panel()).toContain(expected);
      expect(button("Move to mac-mini")).toBeUndefined();

      look = () => Promise.resolve(ready);
      await press("Look again");
      expect(button("Move to mac-mini")).toBeDefined();
      act(() => root.unmount());
      container.remove();
    }
  });

  it("shows changed work again and keeps the chosen project", async () => {
    move = () => Promise.resolve({ kind: "changed", preview: { ...preview, version: "tree-2", files: ["src/late.rs"] }, places: [other, place] });
    await openMoveOf("t-here");
    await press("mac-mini");
    await press("Move to mac-mini");

    expect(panel()).toContain("press Move to mac-mini again.");
    expect(panel()).toContain("src/late.rs");
    await press("Move to mac-mini");
    expect(sentTo("move_to_computer")[1]).toMatchObject({ input: { version: "tree-2", projectId: "p-mini" } });
  });

  it("does not offer changed work to a project that lacks its new start", async () => {
    move = () => Promise.resolve({ kind: "changed", preview: { ...preview, version: "tree-2" }, places: [] });
    await openMoveOf("t-here");
    await press("mac-mini");
    await press("Move to mac-mini");

    expect(panel()).toContain("The work changed after you looked at it.");
    expect(panel()).toContain("No project there has the commits that this work starts from.");
    expect(panel()).not.toContain("press Move to mac-mini again.");
    expect(button("Move to mac-mini")).toBeUndefined();
    expect(button("Look again")).toBeDefined();
  });

  it("takes another project when the chosen one no longer fits changed work", async () => {
    const places = [{ ...place, problem: "pull `main` here first, then try again" }, other];
    move = () => Promise.resolve({ kind: "changed", preview: { ...preview, version: "tree-2" }, places });
    await openMoveOf("t-here");
    await press("mac-mini");
    await press("Move to mac-mini");
    await press("Move to mac-mini");

    expect(sentTo("move_to_computer")[1]).toMatchObject({ input: { version: "tree-2", projectId: "p-copy" } });
  });

  it("goes on with an unfinished move instead of asking where to", async () => {
    events = [started({ window: "w", computerId: "c-mini", name: "mac-mini" })];
    look = () => Promise.resolve({ kind: "opened", computer: "mac-mini", key: "HA-8" });
    await openMoveOf("t-here");

    expect(panel()).toContain("This task already reached mac-mini, where it is HA-8, but it is not closed on this computer yet.");
    await press("Finish the move");

    expect(sentTo("move_to_computer")).toEqual([
      { input: { route: { taskId: "t-here", from: null, to: "c-mini" }, version: null, projectId: null } },
    ]);
  });

  it("can keep a task whose move can never be finished", async () => {
    events = [started({ window: "w", computerId: "c-mini", name: "mac-mini" })];
    look = () => Promise.reject(new Error("mac-mini is out of reach"));
    await openMoveOf("t-here");

    expect(container.querySelector('[role="alert"]')?.textContent).toBe("mac-mini is out of reach");
    expect(panel()).toContain("both computers would work on it");
    await press("Keep it here");

    expect(sentTo("keep_moving_task")).toEqual([{ route: { taskId: "t-here", from: null, to: null } }]);
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(container.querySelector(".receipt")?.textContent).toContain("HA-4 is open again on this computer");
    expect(sentTo("look_at_move")).toHaveLength(1);
    await press("Move to a computer");
    expect(button("mac-mini")).toBeDefined();
    expect(button("Through GitHub")).toBeDefined();
  });

  it("offers to keep the task only while a move to a computer is unfinished", async () => {
    look = () => Promise.reject(new Error("it has a pull request"));
    await openMoveOf("t-here");
    await press("mac-mini");

    expect(button("Look again")).toBeDefined();
    expect(button("Keep it here")).toBeUndefined();
  });
});
