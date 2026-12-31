import type { Card } from "@contract";

const CONFIRMED_OPTION = "tester-confirmed";

export function isWithTester(taskId: string, cards: Card[]): boolean {
  return cards.some(
    ({ taskId: owner, resolvedAtMs, shape }) =>
      owner === taskId &&
      resolvedAtMs == null &&
      shape.kind === "decision" &&
      shape.options.some((option) => option.id === CONFIRMED_OPTION),
  );
}
