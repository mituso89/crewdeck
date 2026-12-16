import { describe, expect, it } from "vitest";

import { projectKey, taskKey } from "./keys";

describe("projectKey", () => {
  it("uses the first two letters of a single word", () => {
    expect(projectKey("crewdeck")).toBe("CR");
  });

  it("uses the initials of the first two words", () => {
    expect(projectKey("My Project")).toBe("MP");
    expect(projectKey("the big build")).toBe("TB");
  });

  it("handles odd whitespace", () => {
    expect(projectKey("  spaced   out  ")).toBe("SO");
  });
});

describe("taskKey", () => {
  it("joins project key and number", () => {
    expect(taskKey("CR", 5)).toBe("CR-5");
  });
});
