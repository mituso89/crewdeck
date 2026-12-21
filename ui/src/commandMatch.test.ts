import { describe, expect, it } from "vitest";

import type { Command, CommandGroup } from "./commands";
import { matchScore, resultOrder, searchCommands } from "./commandMatch";

function command(
  id: string,
  name: string,
  group: CommandGroup,
  extra: Partial<Pick<Command, "description" | "keywords" | "disabledReason">> = {},
): Command {
  return {
    id: id as Command["id"],
    name,
    description: extra.description ?? "",
    group,
    keywords: extra.keywords ?? [],
    disabledReason: extra.disabledReason ?? null,
    keys: null,
    run: () => {},
  };
}

const board = command("board.toggle", "Open the task board", "window", {
  description: "Every task, grouped by state",
  keywords: ["board", "tasks"],
});
const settings = command("settings.open", "Open settings", "window", {
  description: "Projects, agents and crew actions",
  keywords: ["preferences"],
});
const maximize = command("card.maximize", "Maximize the card", "cards", {
  description: "Give the shown card the whole window",
  disabledReason: "No card to act on",
});
const next = command("card.next", "Next card", "cards", { description: "Move one card forward" });
const task = command("task.open:t1", "Fix sync after sleep", "tasks", {
  description: "CR-4 · Waiting on you",
  keywords: ["CR-4", "task"],
});
const all = [board, settings, next, maximize, task];

describe("matchScore", () => {
  it("matches words in any order and ignores case", () => {
    expect(matchScore(board, "BOARD task")).not.toBeNull();
    expect(matchScore(board, "task open")).not.toBeNull();
  });

  it("forgives missing letters within the name", () => {
    expect(matchScore(settings, "setngs")).not.toBeNull();
    expect(matchScore(board, "otb")).not.toBeNull();
  });

  it("matches keywords and descriptions", () => {
    expect(matchScore(settings, "prefer")).not.toBeNull();
    expect(matchScore(settings, "agents")).not.toBeNull();
    expect(matchScore(task, "cr-4")).not.toBeNull();
  });

  it("rejects a query when any word fails", () => {
    expect(matchScore(board, "board zebra")).toBeNull();
    expect(matchScore(next, "xyz")).toBeNull();
  });

  it("ranks a name match above a description match", () => {
    const named = matchScore(next, "card") ?? 0;
    const described = matchScore(command("x", "Something else", "cards", { description: "a card" }), "card") ?? 0;
    expect(named).toBeGreaterThan(described);
  });
});

describe("searchCommands", () => {
  it("lists every command under its group when the query is empty", () => {
    const groups = searchCommands(all, "");
    expect(groups.map((entry) => entry.group)).toEqual(["window", "cards", "tasks"]);
    expect(resultOrder(groups)).toEqual(all);
  });

  it("puts the best match first and groups follow their best match", () => {
    const groups = searchCommands(all, "sleep");
    expect(groups.map((entry) => entry.group)).toEqual(["tasks"]);
    expect(resultOrder(searchCommands(all, "card"))[0]).toBe(next);
  });

  it("keeps disabled matches visible after the enabled ones", () => {
    const order = resultOrder(searchCommands(all, "card"));
    expect(order).toContain(maximize);
    expect(order.indexOf(maximize)).toBeGreaterThan(order.indexOf(next));
  });

  it("returns nothing when nothing matches", () => {
    expect(searchCommands(all, "qqq")).toEqual([]);
  });
});
