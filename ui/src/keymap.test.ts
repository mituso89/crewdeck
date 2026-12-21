import { describe, expect, it } from "vitest";

import { type ChordEvent, chordFromEvent, chordProblem, formatChord } from "./keymap";

function event(key: string, init: Partial<ChordEvent> = {}): ChordEvent {
  return { key, code: "", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, ...init };
}

describe("chordFromEvent", () => {
  it("names Ctrl as Mod off a Mac and Cmd as Mod on a Mac", () => {
    expect(chordFromEvent(event("b", { ctrlKey: true }), "other")).toBe("Mod+B");
    expect(chordFromEvent(event("b", { metaKey: true }), "mac")).toBe("Mod+B");
    expect(chordFromEvent(event("b", { ctrlKey: true }), "mac")).toBe("Ctrl+B");
    expect(chordFromEvent(event("b", { ctrlKey: true, metaKey: true }), "mac")).toBe("Mod+Ctrl+B");
  });

  it("orders modifiers and reads shifted keys by their unshifted name", () => {
    expect(chordFromEvent(event("}", { ctrlKey: true, shiftKey: true }), "other")).toBe("Mod+Shift+]");
    expect(chordFromEvent(event("!", { ctrlKey: true, shiftKey: true, code: "Digit1" }), "other")).toBe(
      "Mod+Shift+1",
    );
    expect(chordFromEvent(event("@", { ctrlKey: true, shiftKey: true }), "other")).toBe("Mod+Shift+2");
    expect(chordFromEvent(event("ß", { altKey: true, code: "KeyS" }), "mac")).toBe("Alt+S");
    expect(chordFromEvent(event(",", { ctrlKey: true, code: "Comma" }), "other")).toBe("Mod+,");
    expect(chordFromEvent(event("F5"), "other")).toBe("F5");
  });

  it("waits for a real key while only modifiers are down", () => {
    expect(chordFromEvent(event("Control", { ctrlKey: true, code: "ControlLeft" }), "other")).toBeNull();
    expect(chordFromEvent(event("Shift", { shiftKey: true, code: "ShiftLeft" }), "other")).toBeNull();
  });
});

describe("formatChord", () => {
  it("shows Ctrl off a Mac and Cmd on a Mac", () => {
    expect(formatChord("Mod+Shift+]", "other")).toBe("Ctrl+Shift+]");
    expect(formatChord("Mod+Shift+]", "mac")).toBe("Cmd+Shift+]");
    expect(formatChord("Ctrl+Alt+K", "mac")).toBe("Ctrl+Opt+K");
  });
});

describe("chordProblem", () => {
  it("refuses keys that belong to typing, editing or closing", () => {
    expect(chordProblem("K", "other")).toBe("Add Ctrl or Alt: K alone is for typing.");
    expect(chordProblem("Shift+K", "mac")).toBe("Add Cmd, Ctrl or Opt: Shift+K alone is for typing.");
    expect(chordProblem("Mod+C", "other")).toBe("Ctrl+C is kept for editing text.");
    expect(chordProblem("Mod+Shift+Z", "other")).toBe("Ctrl+Shift+Z is kept for editing text.");
    expect(chordProblem("Mod+Q", "mac")).toBe("Cmd+Q belongs to macOS.");
    expect(chordProblem("Escape", "other")).toContain("Esc always closes");
  });

  it("accepts command chords and function keys", () => {
    expect(chordProblem("Mod+Shift+B", "other")).toBeNull();
    expect(chordProblem("Alt+C", "other")).toBeNull();
    expect(chordProblem("Mod+Q", "other")).toBeNull();
    expect(chordProblem("F6", "other")).toBeNull();
  });
});
