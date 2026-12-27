import type { Card } from "@contract";

const NAMED_TASKS = 3;

export function cardTaskKeys(card: Card, keyOfTaskId: (taskId: string) => string): string {
  const together = card.together ?? [];
  if (together.length === 0) {
    return keyOfTaskId(card.taskId);
  }
  const named = together.slice(0, NAMED_TASKS).map(keyOfTaskId).join(", ");
  return together.length > NAMED_TASKS ? `${named} +${together.length - NAMED_TASKS}` : named;
}

export function landsTogether(card: Card): boolean {
  return (card.together ?? []).length > 0;
}
