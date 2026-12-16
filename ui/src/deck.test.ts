import { describe, expect, it } from "vitest";

import { deckReducer, emptyDeck, newCount, shownCardId } from "./deck";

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

  it("put aside moves the card to the end", () => {
    let state = deckReducer(emptyDeck, { type: "sync", ids: ["a", "b", "c"] });
    state = deckReducer(state, { type: "putAside", id: "a" });
    expect(state.order).toEqual(["b", "c", "a"]);
    expect(shownCardId(state)).toBe("b");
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

  it("leave ignores a card that is not in the deck", () => {
    const state = deckReducer(emptyDeck, { type: "sync", ids: ["a"] });
    expect(deckReducer(state, { type: "leave", id: "z" })).toBe(state);
  });
});
