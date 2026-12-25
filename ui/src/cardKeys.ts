import type { Card } from "@contract";

import { decisionOptions } from "./options";

export function cardAnswerForKey(card: Card, key: number): { optionId: string | null } | null {
  if (card.shape.kind === "note") {
    return key === 1 ? { optionId: null } : null;
  }
  const option = decisionOptions(card.shape.options, card.purpose).find((view) => view.key === key);
  return option ? { optionId: option.id } : null;
}

export function needsConfirm(card: Card, optionId: string | null): boolean {
  return card.purpose === "merge" && optionId === "discard";
}

export function cardCanBeShared(card: Card): boolean {
  return card.purpose === "decision" || card.purpose === "note";
}

export function cardAcceptsNote(card: Card): boolean {
  return card.shape.kind === "decision" && (card.purpose === "decision" || card.purpose === "merge");
}
