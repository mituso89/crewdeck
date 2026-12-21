import { describe, expect, it } from "vitest";

import type { Card, Conversation, Exchange } from "@contract";

import { answerText, dayLabel, rowTime, threadItems } from "./thread";

const at = (day: number, hour: number, minute: number) => new Date(2026, 11, day, hour, minute).getTime();
const now = at(21, 18, 0);

function message(id: string, text: string, sentAtMs: number, reply: string | null, handledAtMs: number | null): Exchange {
  return { messageId: id, projectId: "p", text, sentAtMs, handledAtMs, reply };
}

function card(id: string, createdAtMs: number, resolvedAtMs: number | null, answer: string | null): Card {
  return {
    id,
    taskId: "t",
    title: `${id} title`,
    bodyHtml: "",
    shape: {
      kind: "decision",
      options: [
        { id: "a", label: "Await the queue", recommended: true },
        { id: "b", label: "Retry", recommended: false },
      ],
      answer,
      expiredAtMs: null,
    },
    purpose: "decision",
    createdAtMs,
    resolvedAtMs,
  };
}

describe("answerText", () => {
  it("names the chosen option in the past tense", () => {
    expect(answerText(card("c", 1, 2, "a"))).toBe('Chose "Await the queue"');
  });

  it("says a note was acknowledged and leaves open or expired cards unanswered", () => {
    const note: Card = { ...card("n", 1, 2, null), shape: { kind: "note" }, purpose: "note" };
    expect(answerText(note)).toBe("Acknowledged");
    expect(answerText(card("c", 1, null, null))).toBeNull();
    expect(answerText(card("c", 1, 2, null))).toBeNull();
  });
});

describe("time labels", () => {
  it("labels days relative to now", () => {
    expect(dayLabel(at(21, 9, 0), now)).toBe("Today");
    expect(dayLabel(at(20, 23, 59), now)).toBe("Yesterday");
    expect(dayLabel(at(14, 9, 0), now)).toBe("Mon 14 Dec");
  });

  it("shows a clock time for today and a date before that", () => {
    expect(rowTime(at(21, 9, 5), now)).toBe("09:05");
    expect(rowTime(at(14, 9, 5), now)).toBe("14 Dec");
  });
});

describe("threadItems", () => {
  it("weaves words, replies, cards and answers into one timeline with dividers", () => {
    const conversation: Conversation = {
      messages: [
        message("m1", "fix the flaky test", at(20, 10, 0), "The crew has it under way.", at(20, 10, 1)),
        message("m2", "and the docs", at(21, 9, 0), null, null),
      ],
      cards: [card("c1", at(20, 10, 2), at(21, 9, 30), "a"), card("c2", at(21, 9, 31), null, null)],
    };
    const items = threadItems(conversation, now).map((item) => {
      switch (item.type) {
        case "day":
        case "time":
          return `${item.type}:${item.label}`;
        case "card":
          return `card:${item.card.id}`;
        default:
          return `${item.type}:${item.text}`;
      }
    });
    expect(items).toEqual([
      "day:Yesterday",
      "time:10:00",
      "said:fix the flaky test",
      "replied:The crew has it under way.",
      "card:c1",
      "day:Today",
      "time:09:00",
      "said:and the docs",
      "time:09:30",
      'answered:Chose "Await the queue"',
      "card:c2",
    ]);
  });

  it("is empty for an empty conversation", () => {
    expect(threadItems({ messages: [], cards: [] }, now)).toEqual([]);
  });
});
