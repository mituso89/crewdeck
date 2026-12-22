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
    expect(views.map((view) => view.style)).toEqual(["outlined", "outlined", "primary"]);
  });

  it("falls back to the first option when none is recommended", () => {
    const views = decisionOptions([option("a"), option("b")]);
    expect(views.map((view) => view.id)).toEqual(["b", "a"]);
    expect(views.find((view) => view.id === "a")?.key).toBe(1);
  });

  it("highlights nothing when nobody recommended an option", () => {
    const views = decisionOptions([option("a"), option("b"), option("c")]);
    expect(views.map((view) => view.style)).toEqual(["outlined", "outlined", "outlined"]);
    const stored = decisionOptions([{ id: "a", label: "a" }, { id: "b", label: "b" }]);
    expect(stored.map((view) => view.style)).toEqual(["outlined", "outlined"]);
  });

  it("highlights the recommended option wherever it stands", () => {
    const views = decisionOptions([option("a"), option("b", true), option("c")]);
    expect(views.filter((view) => view.style === "primary").map((view) => view.id)).toEqual(["b"]);
  });

  it("keeps permission choices equal even when a stored card marks one", () => {
    const views = decisionOptions([option("allow", true), option("reject")], "permission");
    expect(views.map((view) => view.style)).toEqual(["outlined", "outlined"]);
    expect(views.find((view) => view.id === "allow")?.key).toBe(1);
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
