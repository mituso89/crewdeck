import type { TaskSummary } from "@contract";

export interface TaskGroups {
  waiting: TaskSummary[];
  working: TaskSummary[];
  queued: TaskSummary[];
  done: TaskSummary[];
}

export function groupTasks(tasks: TaskSummary[]): TaskGroups {
  const byNumber = (a: TaskSummary, b: TaskSummary) => a.number - b.number;
  return {
    waiting: tasks.filter((task) => task.state === "waiting").sort(byNumber),
    working: tasks.filter((task) => task.state === "running").sort(byNumber),
    queued: tasks.filter((task) => task.state === "queued").sort(byNumber),
    done: tasks
      .filter((task) => task.state === "done" || task.state === "failed" || task.state === "cancelled")
      .sort((a, b) => b.updatedAtMs - a.updatedAtMs),
  };
}
