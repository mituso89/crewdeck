import { describe, expect, it } from "vitest";

import { deckReducer, emptyDeck, newAhead, newBehind, newCount, shownCardId } from "./deck";

describe("deckReducer", () => {
  it("shows the first card on first sync and counts the rest as new", () => {
    const state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    expect(shownCardId(state)).toBe("a");
    expect(newCount(state)).toBe(1);
  });

  it("keeps order stable across refetches and appends arrivals", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "sync", ids: ["a", "b", "c"] });
    expect(state.order).toEqual(["a", "b", "c"]);
    expect(shownCardId(state)).toBe("a");
    expect(newCount(state)).toBe(2);
  });

  it("an arrival never replaces the shown card", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a"] });
    state = deckReducer(state, { type: "sync", ids: ["a", "b"] });
    expect(shownCardId(state)).toBe("a");
  });

  it("answering removes the card and advances to the next", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b", "c"] });
    state = deckReducer(state, { type: "answer", id: "a" });
    expect(state.order).toEqual(["b", "c"]);
    expect(shownCardId(state)).toBe("b");
    expect(newCount(state)).toBe(0 + 1);
  });

  it("answering the last card clamps the index", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "answer", id: "a" });
    state = deckReducer(state, { type: "answer", id: "b" });
    expect(state.order).toEqual([]);
    expect(state.index).toBe(-1);
  });

  it("put aside takes the shown card out of the deck unanswered and keeps it aside", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b", "c"] });
    state = deckReducer(state, { type: "putAside", id: "a" });
    expect(state.order).toEqual(["b", "c"]);
    expect(state.aside).toEqual(["a"]);
    expect(shownCardId(state)).toBe("b");
    state = deckReducer(state, { type: "sync", ids: ["a", "b", "c"] });
    expect(state.order).toEqual(["b", "c"]);
    expect(state.aside).toEqual(["a"]);
  });

  it("putting aside the last card clamps to the one before it or empties the deck", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "next" });
    state = deckReducer(state, { type: "putAside", id: "b" });
    expect(shownCardId(state)).toBe("a");
    state = deckReducer(state, { type: "putAside", id: "a" });
    expect(state.order).toEqual([]);
    expect(state.index).toBe(-1);
    expect(state.aside).toEqual(["b", "a"]);
  });

  it("a card answered elsewhere leaves the aside pile on sync", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "putAside", id: "a" });
    state = deckReducer(state, { type: "sync", ids: ["b"] });
    expect(state.aside).toEqual([]);
  });

  it("bringing a card back shows it in its own place", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b", "c"] });
    state = deckReducer(state, { type: "putAside", id: "a" });
    state = deckReducer(state, { type: "next" });
    state = deckReducer(state, { type: "bringBack", id: "a" });
    expect(state.order).toEqual(["a", "b", "c"]);
    expect(shownCardId(state)).toBe("a");
    expect(state.aside).toEqual([]);
  });

  it("bringing a card back into an empty deck shows it", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a"] });
    state = deckReducer(state, { type: "putAside", id: "a" });
    state = deckReducer(state, { type: "bringBack", id: "a" });
    expect(state.order).toEqual(["a"]);
    expect(shownCardId(state)).toBe("a");
  });

  it("a leaving card cannot be put aside", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "leave", id: "a" });
    expect(deckReducer(state, { type: "putAside", id: "a" })).toBe(state);
  });

  it("show jumps to a card in the deck and marks it seen", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b", "c"] });
    state = deckReducer(state, { type: "show", id: "c" });
    expect(shownCardId(state)).toBe("c");
    expect(newCount(state)).toBe(1);
    expect(newBehind(state)).toBe(true);
    expect(newAhead(state)).toBe(false);
    expect(deckReducer(state, { type: "show", id: "z" })).toBe(state);
  });

  it("arrivals join behind the shown card and the dot points toward them", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a"] });
    expect(newAhead(state)).toBe(false);
    state = deckReducer(state, { type: "sync", ids: ["a", "b", "c"] });
    expect(shownCardId(state)).toBe("a");
    expect(newCount(state)).toBe(2);
    expect(newAhead(state)).toBe(true);
    expect(newBehind(state)).toBe(false);
    state = deckReducer(state, { type: "next" });
    expect(newCount(state)).toBe(1);
    state = deckReducer(state, { type: "next" });
    expect(newCount(state)).toBe(0);
    expect(newAhead(state)).toBe(false);
  });

  it("paging clamps at the edges and marks cards seen", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "prev" });
    expect(state.index).toBe(0);
    state = deckReducer(state, { type: "next" });
    expect(shownCardId(state)).toBe("b");
    expect(newCount(state)).toBe(0);
    state = deckReducer(state, { type: "next" });
    expect(state.index).toBe(1);
  });

  it("cards answered elsewhere drop out on sync", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "sync", ids: ["b"] });
    expect(state.order).toEqual(["b"]);
    expect(shownCardId(state)).toBe("b");
  });

  it("a leaving card stays shown when a refetch no longer lists it", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "leave", id: "a" });
    state = deckReducer(state, { type: "sync", ids: ["b"] });
    expect(state.order).toEqual(["a", "b"]);
    expect(shownCardId(state)).toBe("a");
    state = deckReducer(state, { type: "answer", id: "a" });
    expect(state.order).toEqual(["b"]);
    expect(shownCardId(state)).toBe("b");
    expect(state.leaving).toBeNull();
  });

  it("a card that stays after a failed answer drops out on the next sync once gone", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b"] });
    state = deckReducer(state, { type: "leave", id: "a" });
    state = deckReducer(state, { type: "stay" });
    expect(state.leaving).toBeNull();
    expect(shownCardId(state)).toBe("a");
    state = deckReducer(state, { type: "sync", ids: ["b"] });
    expect(state.order).toEqual(["b"]);
  });

  it("a decision that arrives waits beside the note being read and comes next", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["n1", "n2"], notes: ["n1", "n2"] });
    state = deckReducer(state, { type: "sync", ids: ["d", "n1", "n2"], notes: ["n1", "n2"] });
    expect(state.order).toEqual(["d", "n1", "n2"]);
    expect(shownCardId(state)).toBe("n1");
    expect(newBehind(state)).toBe(true);
    expect(shownCardId(deckReducer(state, { type: "putAside", id: "n1" }))).toBe("d");
    state = deckReducer(state, { type: "leave", id: "n1" });
    state = deckReducer(state, { type: "sync", ids: ["d", "n2"], notes: ["n2"] });
    expect(shownCardId(state)).toBe("n1");
    state = deckReducer(state, { type: "answer", id: "n1" });
    expect(shownCardId(state)).toBe("d");
    state = deckReducer(state, { type: "answer", id: "d" });
    expect(shownCardId(state)).toBe("n2");
  });

  it("an older decision that arrives late does not replace the shown one", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["d2", "n"], notes: ["n"] });
    state = deckReducer(state, { type: "sync", ids: ["d1", "d2", "n"], notes: ["n"] });
    expect(shownCardId(state)).toBe("d2");
    state = deckReducer(state, { type: "answer", id: "d2" });
    expect(shownCardId(state)).toBe("d1");
  });

  it("a card answered elsewhere leaves the shown card in place", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b", "c"] });
    state = deckReducer(state, { type: "show", id: "c" });
    state = deckReducer(state, { type: "sync", ids: ["b", "c"] });
    expect(shownCardId(state)).toBe("c");
  });

  it("leave ignores a card that is not in the deck", () => {
    const state = deckReducer(emptyDeck, { type: "sync", ids: ["a"] });
    expect(deckReducer(state, { type: "leave", id: "z" })).toBe(state);
  });
});
