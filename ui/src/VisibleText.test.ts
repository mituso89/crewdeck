import { describe, expect, it } from "vitest";

import { visibleParts, visibleString } from "./VisibleText";

describe("visibleParts", () => {
  it("leaves ordinary text of any language alone", () => {
    const text = "naïve 日本語 שלום 👍 <b>&amp;</b>";
    expect(visibleParts(text)).toEqual([{ text, hidden: false }]);
  });

  it.each([
    ["\u202e", "U+202E"],
    ["\u2066", "U+2066"],
    ["\u200f", "U+200F"],
    ["\u200b", "U+200B"],
    ["\ufeff", "U+FEFF"],
    ["\u2028", "U+2028"],
    ["\u0085", "U+0085"],
    ["\u{e0041}", "U+E0041"],
    ["\u001b", "\u241b"],
    ["\r", "\u240d"],
    ["\u007f", "\u2421"],
  ])("names the hidden character %j", (character, name) => {
    expect(visibleParts(`a${character}b`)).toEqual([
      { text: "a", hidden: false },
      { text: name, hidden: true },
      { text: "b", hidden: false },
    ]);
  });

  it("keeps only the line breaks and tabs it was told to keep", () => {
    expect(visibleParts("a\n\tb", "\n\t")).toEqual([{ text: "a\n\tb", hidden: false }]);
    expect(visibleString("a\n\tb")).toBe("a\u240a\u2409b");
  });
});
