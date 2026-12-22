import { describe, expect, it } from "vitest";

import { decisionOptions } from "./options";

function option(id: string, recommended = false) {
  return { id, label: id, recommended };
}

describe("decisionOptions", () => {
  it("gives the recommended option Ctrl+1 and renders it last", () => {
    const views = decisionOptions([
      option("merge", true),
      option("show-pr"),
      option("not-now"),
    ]);
    expect(views.map((view) => view.id)).toEqual(["not-now", "show-pr", "merge"]);
    expect(views.map((view) => view.key)).toEqual([3, 2, 1]);
    expect(views.map((view) => view.style)).toEqual(["plain", "outlined", "primary"]);
  });

  it("falls back to the first option when none is recommended", () => {
    const views = decisionOptions([option("a"), option("b")]);
    expect(views.map((view) => view.id)).toEqual(["b", "a"]);
    expect(views.find((view) => view.id === "a")?.key).toBe(1);
    expect(views.find((view) => view.id === "a")?.style).toBe("primary");
  });

  it("only uses the plain style with three or more options", () => {
    const views = decisionOptions([option("a", true), option("b")]);
    expect(views.map((view) => view.style)).toEqual(["outlined", "primary"]);
  });

  it("keeps Ctrl+1 for a recommended choice on a merge card", () => {
    const landable = decisionOptions([option("land", true), option("discard")], "merge");
    expect(landable.map((view) => [view.id, view.key])).toEqual([
      ["discard", 2],
      ["land", 1],
    ]);
    expect(decisionOptions([option("discard")], "merge")).toEqual([
      { id: "discard", label: "discard", key: 2, style: "outlined" },
    ]);
  });

  it("returns an empty list for no options", () => {
    expect(decisionOptions([])).toEqual([]);
  });
});
