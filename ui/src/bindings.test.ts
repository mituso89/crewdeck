import { describe, expect, it } from "vitest";

import { commandForChord, effectiveBindings, planBind, planClear, planReset, planResetAll } from "./bindings";
import { commandSpecs } from "./commands";

describe("effectiveBindings", () => {
  it("starts from the default key set with no key twice", () => {
    const bindings = effectiveBindings([]);
    expect(bindings.get("search.open")).toBe("Mod+K");
    expect(bindings.get("card.choose.3")).toBe("Mod+3");
    expect(bindings.has("tasks.toggle")).toBe(false);
    const keys = [...bindings.values()];
    expect(new Set(keys).size).toBe(keys.length);
    const unbound = commandSpecs.filter((spec) => spec.defaultKeys === null).map((spec) => spec.id);
    expect(unbound).toEqual([
      "schedules.toggle",
      "tasks.toggle",
      "activity.toggle",
      "settings.close",
      "card.maximize",
    ]);
  });

  it("applies saved keys and cleared keys over the defaults", () => {
    const bindings = effectiveBindings([
      { command: "board.toggle", keys: null },
      { command: "tasks.toggle", keys: "Mod+B" },
      { command: "no.such.command", keys: "Mod+J" },
    ]);
    expect(bindings.has("board.toggle")).toBe(false);
    expect(commandForChord(bindings, "Mod+B")).toBe("tasks.toggle");
    expect(commandForChord(bindings, "Mod+J")).toBeNull();
  });

  it("lets a saved key win over a default that collides with it", () => {
    const bindings = effectiveBindings([{ command: "tasks.toggle", keys: "Mod+B" }]);
    expect(commandForChord(bindings, "Mod+B")).toBe("tasks.toggle");
    expect(bindings.has("board.toggle")).toBe(false);
  });
});

describe("binding plans", () => {
  const defaults = effectiveBindings([]);

  it("binds a free key without a conflict", () => {
    expect(planBind(defaults, "tasks.toggle", "Mod+Shift+T")).toEqual({
      change: { bindings: [{ command: "tasks.toggle", keys: "Mod+Shift+T" }], reset: [] },
      conflict: null,
    });
  });

  it("names the command that holds a key and frees it when moved", () => {
    expect(planBind(defaults, "tasks.toggle", "Mod+B")).toEqual({
      change: {
        bindings: [
          { command: "board.toggle", keys: null },
          { command: "tasks.toggle", keys: "Mod+B" },
        ],
        reset: [],
      },
      conflict: "board.toggle",
    });
  });

  it("records a command's own default as a reset", () => {
    const moved = effectiveBindings([{ command: "board.toggle", keys: "Mod+Shift+B" }]);
    expect(planBind(moved, "board.toggle", "Mod+B")).toEqual({
      change: { bindings: [], reset: ["board.toggle"] },
      conflict: null,
    });
  });

  it("clears to no key, or resets when no key is the default", () => {
    expect(planClear("board.toggle").change).toEqual({ bindings: [{ command: "board.toggle", keys: null }], reset: [] });
    expect(planClear("tasks.toggle").change).toEqual({ bindings: [], reset: ["tasks.toggle"] });
  });

  it("warns when a reset takes its default back from another command", () => {
    const taken = effectiveBindings([
      { command: "board.toggle", keys: null },
      { command: "tasks.toggle", keys: "Mod+B" },
    ]);
    expect(planReset(taken, "board.toggle")).toEqual({
      change: { bindings: [{ command: "tasks.toggle", keys: null }], reset: ["board.toggle"] },
      conflict: "tasks.toggle",
    });
    expect(planReset(defaults, "card.putAside").conflict).toBeNull();
  });

  it("resets everything that was changed", () => {
    expect(
      planResetAll([
        { command: "board.toggle", keys: null },
        { command: "tasks.toggle", keys: "Mod+B" },
      ]).change,
    ).toEqual({ bindings: [], reset: ["board.toggle", "tasks.toggle"] });
  });
});
