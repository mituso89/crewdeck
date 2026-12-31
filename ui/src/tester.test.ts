import { describe, expect, it } from "vitest";

import type { Card } from "@contract";

import { isWithTester } from "./tester";

function card(option: string, resolvedAtMs: number | null = null): Card {
  return {
    id: "c",
    taskId: "t1",
    title: "x",
    bodyHtml: "",
    shape: { kind: "decision", options: [{ id: option, label: option, recommended: false }] },
    purpose: "decision",
    createdAtMs: 1,
    resolvedAtMs,
    together: [],
  } as unknown as Card;
}

describe("isWithTester", () => {
  it("is true only for the task of an open tester card", () => {
    expect(isWithTester("t1", [card("merge"), card("tester-confirmed")])).toBe(true);
    expect(isWithTester("t2", [card("tester-confirmed")])).toBe(false);
    expect(isWithTester("t1", [card("tester-confirmed", 5)])).toBe(false);
    expect(isWithTester("t1", [card("merge")])).toBe(false);
    expect(isWithTester("t1", [card("open-for-tester"), card("without-tester")])).toBe(false);
  });
});
