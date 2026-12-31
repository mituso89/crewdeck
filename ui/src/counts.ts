import type { TaskSummary, TaskState } from "@contract";

export function countTasksByState(tasks: TaskSummary[]): Partial<Record<TaskState, number>> {
  const counts: Partial<Record<TaskState, number>> = {};
  for (const task of tasks) {
    counts[task.state] = (counts[task.state] ?? 0) + 1;
  }
  return counts;
}
