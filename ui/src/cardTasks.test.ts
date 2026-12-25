import { describe, expect, it } from "vitest";

import type { Card } from "@contract";

import { cardTaskKeys, landsTogether } from "./cardTasks";

function card(together?: string[]): Card {
  return {
    id: "card",
    taskId: "1",
    title: "Land these tasks together?",
    bodyHtml: "",
    shape: { kind: "note" },
    purpose: "merge",
    createdAtMs: 1,
    ...(together ? { together } : {}),
  };
}

const keyOf = (id: string) => `CR-${id}`;

describe("cardTaskKeys", () => {
  it("names the one task of an ordinary card", () => {
    expect(cardTaskKeys(card(), keyOf)).toBe("CR-1");
    expect(landsTogether(card())).toBe(false);
  });

  it("names every task of a card that lands up to three together", () => {
    expect(cardTaskKeys(card(["1", "2", "3"]), keyOf)).toBe("CR-1, CR-2, CR-3");
    expect(landsTogether(card(["1", "2", "3"]))).toBe(true);
  });

  it("counts the tasks after the third", () => {
    expect(cardTaskKeys(card(["1", "2", "3", "4", "5"]), keyOf)).toBe("CR-1, CR-2, CR-3 +2");
  });
});
