import type { Card, Task } from "@contract";

export function withOpenDecisions(tasks: Task[], openCards: Card[]): Task[] {
  const undecided = new Set(
    openCards
      .filter(
        (card) =>
          card.shape.kind === "decision" &&
          card.shape.answer == null &&
          card.shape.expiredAtMs == null,
      )
      .map((card) => card.taskId),
  );
  if (undecided.size === 0) {
    return tasks;
  }
  return tasks.map((task) =>
    (task.state === "queued" || task.state === "running") && undecided.has(task.id)
      ? { ...task, state: "waiting" as const }
      : task,
  );
}
