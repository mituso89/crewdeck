import { describe, expect, it, vi } from "vitest";

import type { Card, Task } from "@contract";

import { buildCommands, type Command, type CommandActions, commandIds, type CommandState } from "./commands";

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
  bodyHtml: "",
  shape: {
    kind: "decision",
    options: [
      { id: "a", label: "Postgres", recommended: false },
      { id: "b", label: "SQLite", recommended: true },
    ],
  },
  purpose: "decision",
  createdAtMs: 0,
};

function state(overrides: Partial<CommandState> = {}): CommandState {
  return {
    settingsOpen: false,
    hasProject: true,
    overlay: "none",
    view: "stack",
    shownCard: card,
    confirming: false,
    away: null,
    index: 0,
    total: 2,
    tasks: [task],
    keyOfTask: () => "CR-4",
    keyHint: (id) => (id === "board.toggle" ? "Ctrl+B" : null),
    ...overrides,
  };
}

function actions(): CommandActions {
  return {
    closeSettings: vi.fn(),
    openSettings: vi.fn(),
    focusInput: vi.fn(),
    focusReply: vi.fn(),
    setOverlay: vi.fn(),
    showDeck: vi.fn(),
    page: vi.fn(),
    setMaximized: vi.fn(),
    putAside: vi.fn(),
    answerKey: vi.fn(),
    openRecord: vi.fn(),
  };
}

function byId(commands: Command[], id: string): Command | undefined {
  return commands.find((command) => command.id === id);
}

describe("buildCommands", () => {
  it("gives every command a unique id from the registry or a task id", () => {
    const commands = buildCommands(state({ overlay: "board" }), actions());
    const ids = commands.map((command) => command.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const id of ids) {
      expect((commandIds as readonly string[]).includes(id) || id.startsWith("task.open:")).toBe(true);
    }
  });

  it("explains why card commands cannot run without a card", () => {
    const commands = buildCommands(state({ shownCard: null, total: 0, index: -1 }), actions());
    expect(byId(commands, "card.maximize")?.disabledReason).toBe("No card to act on");
    expect(byId(commands, "card.putAside")?.disabledReason).toBe("No card to act on");
    expect(byId(commands, "card.next")?.disabledReason).toBe("No cards are waiting");
    expect(commands.some((command) => command.id.startsWith("card.choose."))).toBe(false);
  });

  it("stops paging at either end of the stack", () => {
    const first = buildCommands(state({ index: 0, total: 2 }), actions());
    expect(byId(first, "card.previous")?.disabledReason).toBe("This is the first card");
    expect(byId(first, "card.next")?.disabledReason).toBeNull();
    const last = buildCommands(state({ index: 1, total: 2 }), actions());
    expect(byId(last, "card.next")?.disabledReason).toBe("This is the last card");
  });

  it("offers the shown card's choices by their keys", () => {
    const act = actions();
    const commands = buildCommands(state(), act);
    expect(byId(commands, "card.choose.1")?.name).toBe("Answer “SQLite”");
    expect(byId(commands, "card.choose.2")?.name).toBe("Answer “Postgres”");
    byId(commands, "card.choose.2")?.run();
    expect(act.answerKey).toHaveBeenCalledWith(2);
  });

  it("disables answering while the card is out of view", () => {
    const covered = buildCommands(state({ overlay: "board" }), actions());
    expect(byId(covered, "card.choose.1")?.disabledReason).toBe("Bring the card into view to answer");
    const listed = buildCommands(state({ view: "list" }), actions());
    expect(byId(listed, "card.choose.1")?.disabledReason).not.toBeNull();
  });

  it("hides the deck view already on screen", () => {
    const commands = buildCommands(state({ view: "list" }), actions());
    expect(byId(commands, "deck.list")).toBeUndefined();
    expect(byId(commands, "deck.stack")).toBeDefined();
    expect(byId(buildCommands(state({ view: "list", overlay: "board" }), actions()), "deck.list")).toBeDefined();
  });

  it("names toggles by what they will do", () => {
    expect(byId(buildCommands(state(), actions()), "board.toggle")?.name).toBe("Open the task board");
    expect(byId(buildCommands(state({ overlay: "board" }), actions()), "board.toggle")?.name).toBe(
      "Close the task board",
    );
    expect(byId(buildCommands(state({ overlay: "maximized" }), actions()), "card.maximize")?.name).toBe(
      "Restore the card",
    );
  });

  it("leaves settings before running a home command", () => {
    const act = actions();
    const commands = buildCommands(state({ settingsOpen: true }), act);
    expect(byId(commands, "settings.open")).toBeUndefined();
    byId(commands, "task.open:task-1")?.run();
    expect(act.closeSettings).toHaveBeenCalledTimes(1);
    expect(act.openRecord).toHaveBeenCalledWith("task-1");
    byId(commands, "settings.close")?.run();
    expect(act.closeSettings).toHaveBeenCalledTimes(2);
  });

  it("lists each task with its key and state", () => {
    const entry = byId(buildCommands(state(), actions()), "task.open:task-1");
    expect(entry?.name).toBe("Fix sync after sleep");
    expect(entry?.description).toBe("CR-4 · Waiting on you");
    expect(entry?.group).toBe("tasks");
  });

  it("opens the overlay it names when run from settings", () => {
    const act = actions();
    const commands = buildCommands(state({ settingsOpen: true, overlay: "board" }), act);
    expect(byId(commands, "board.toggle")?.name).toBe("Open the task board");
    byId(commands, "board.toggle")?.run();
    expect(act.closeSettings).toHaveBeenCalledTimes(1);
    expect(act.setOverlay).toHaveBeenLastCalledWith("board");
    byId(buildCommands(state({ settingsOpen: true, overlay: "tasks" }), act), "tasks.toggle")?.run();
    expect(act.setOverlay).toHaveBeenLastCalledWith("tasks");
    byId(buildCommands(state({ settingsOpen: true, overlay: "activity" }), act), "activity.toggle")?.run();
    expect(act.setOverlay).toHaveBeenLastCalledWith("activity");
  });

  it("closes the overlay it names when it is open", () => {
    const act = actions();
    byId(buildCommands(state({ overlay: "board" }), act), "board.toggle")?.run();
    expect(act.setOverlay).toHaveBeenLastCalledWith("none");
    byId(buildCommands(state({ overlay: "maximized" }), act), "tasks.toggle")?.run();
    expect(act.setOverlay).toHaveBeenLastCalledWith("tasks");
  });

  it("needs a project before focusing the input", () => {
    const commands = buildCommands(state({ hasProject: false }), actions());
    expect(byId(commands, "input.focus")?.disabledReason).toBe("Add a project in settings first");
  });
});
