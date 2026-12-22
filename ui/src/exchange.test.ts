import { describe, expect, it } from "vitest";

import type { Exchange } from "@contract";

import { EXCHANGE_FADE_MS, aboveInput } from "./exchange";

function exchange(overrides: Partial<Exchange>): Exchange {
  return {
    messageId: "m",
    projectId: "p",
    text: "please fix the build",
    sentAtMs: 1_000,
    handledAtMs: null,
    reply: null,
    ...overrides,
  };
}

describe("aboveInput", () => {
  const now = 100_000;

  it("shows a pending exchange", () => {
    expect(aboveInput(exchange({}), null, now)).toEqual({
      kind: "exchange",
      text: "please fix the build",
      reply: null,
    });
  });

  it("shows the reply once handled", () => {
    const view = aboveInput(exchange({ handledAtMs: 2_000, reply: "Under way." }), null, now);
    expect(view).toEqual({ kind: "exchange", text: "please fix the build", reply: "Under way." });
  });

  it("falls back to status with neither exchange nor receipt", () => {
    expect(aboveInput(null, null, now)).toEqual({ kind: "status" });
  });

  it("a pending exchange never fades", () => {
    const view = aboveInput(exchange({ sentAtMs: 1 }), null, now + EXCHANGE_FADE_MS * 10);
    expect(view.kind).toBe("exchange");
  });

  it("hides a handled exchange older than the fade", () => {
    const stale = exchange({ sentAtMs: 1, handledAtMs: now - EXCHANGE_FADE_MS - 1 });
    expect(aboveInput(stale, null, now)).toEqual({ kind: "status" });
  });

  it("a faded exchange falls back to the receipt", () => {
    const stale = exchange({ sentAtMs: 1, handledAtMs: now - EXCHANGE_FADE_MS - 1 });
    const receipt = { text: 'Chose "Merge" on CR-1', error: false, atMs: 2 };
    expect(aboveInput(stale, receipt, now)).toEqual({
      kind: "receipt",
      text: 'Chose "Merge" on CR-1',
      error: false,
    });
  });

  it("the newer receipt wins over the exchange", () => {
    const receipt = { text: "err", error: true, atMs: 5_000 };
    expect(aboveInput(exchange({ sentAtMs: 1_000 }), receipt, now)).toEqual({
      kind: "receipt",
      text: "err",
      error: true,
    });
  });

  it("a receipt newer than the reply wins over the handled exchange", () => {
    const receipt = { text: 'Chose "Merge" on CR-1', error: false, atMs: 5_000 };
    const handled = exchange({ sentAtMs: 1_000, handledAtMs: 2_000, reply: "Under way." });
    expect(aboveInput(handled, receipt, now).kind).toBe("receipt");
  });

  it("a reply that lands after a receipt from the same turn is shown", () => {
    const receipt = { text: 'Chose "Merge" on CR-1', error: false, atMs: 10_000 };
    const handled = exchange({ sentAtMs: 1_000, handledAtMs: 40_000, reply: "Merged it." });
    expect(aboveInput(handled, receipt, now)).toEqual({
      kind: "exchange",
      text: "please fix the build",
      reply: "Merged it.",
    });
  });

  it("hides the last reply while a decision is open", () => {
    const handled = exchange({ sentAtMs: 1_000, handledAtMs: 2_000, reply: "Under way." });
    expect(aboveInput(handled, null, now, true)).toEqual({ kind: "status" });
  });

  it("still shows a message on its way, and a receipt, while a decision is open", () => {
    const receipt = { text: "err", error: true, atMs: 5_000 };
    const handled = exchange({ sentAtMs: 1_000, handledAtMs: 2_000, reply: "Under way." });
    expect(aboveInput(exchange({}), null, now, true).kind).toBe("exchange");
    expect(aboveInput(handled, receipt, now, true).kind).toBe("receipt");
  });

  it("the newer exchange wins over the receipt", () => {
    const receipt = { text: "done", error: false, atMs: 500 };
    expect(aboveInput(exchange({ sentAtMs: 1_000 }), receipt, now).kind).toBe("exchange");
  });
});
