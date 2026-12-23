import { describe, expect, it } from "vitest";

import { projectLabel } from "./projectLabel";

function label(...paths: string[]) {
  const projects = paths.map((repoPath, at) => ({ id: String(at), name: "api", repoPath }));
  return projects.map((project) => projectLabel(project, projects).full);
}

describe("projectLabel", () => {
  it("shows a unique name alone", () => {
    expect(label("/work/api")).toEqual(["api"]);
  });

  it("tells equal names apart by the shortest part of the path that differs", () => {
    expect(label("/work/api", "/home/api")).toEqual(["api (work)", "api (home)"]);
    expect(label("/a/x/api", "/b/x/api")).toEqual(["api (a/x)", "api (b/x)"]);
    expect(label("C:\\work\\api", "C:\\home\\api")).toEqual(["api (work)", "api (home)"]);
  });

  it("stays distinct when folders are nested or named differently", () => {
    expect(label("/api", "/x/api")).toEqual(["api (/api)", "api (x)"]);
    expect(label("/work/one", "/work/two")).toEqual(["api (one)", "api (two)"]);
  });
});
