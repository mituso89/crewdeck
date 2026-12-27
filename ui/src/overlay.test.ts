import { describe, expect, it } from "vitest";

import { closeOverlay, coversDeck, toggleOverlay } from "./overlay";

describe("toggleOverlay", () => {
  it("restores a maximized card when a dock list opens", () => {
    expect(toggleOverlay("maximized", "tasks")).toBe("tasks");
    expect(toggleOverlay("maximized", "activity")).toBe("activity");
  });

  it("closes an open dock list when the card is maximized", () => {
    expect(toggleOverlay("tasks", "maximized")).toBe("maximized");
    expect(toggleOverlay("activity", "maximized")).toBe("maximized");
  });

  it("switches between the two dock lists", () => {
    expect(toggleOverlay("activity", "tasks")).toBe("tasks");
    expect(toggleOverlay("tasks", "activity")).toBe("activity");
  });

  it("closes the same overlay when toggled again", () => {
    expect(toggleOverlay("maximized", "maximized")).toBe("none");
    expect(toggleOverlay("tasks", "tasks")).toBe("none");
    expect(toggleOverlay("none", "activity")).toBe("activity");
  });
});

describe("closeOverlay", () => {
  it("restores the card size only when it is maximized", () => {
    expect(closeOverlay("maximized", "maximized")).toBe("none");
    expect(closeOverlay("tasks", "maximized")).toBe("tasks");
    expect(closeOverlay("none", "maximized")).toBe("none");
  });
});

describe("coversDeck", () => {
  it("is true only for the centred board and task record", () => {
    expect(coversDeck("board")).toBe(true);
    expect(coversDeck("record")).toBe(true);
    expect(coversDeck("moved")).toBe(true);
    expect(coversDeck("none")).toBe(false);
    expect(coversDeck("maximized")).toBe(false);
    expect(coversDeck("tasks")).toBe(false);
  });
});
