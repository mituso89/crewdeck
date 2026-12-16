import type { Task } from "@contract";

export interface TaskGroups {
  waiting: Task[];
  working: Task[];
  queued: Task[];
}

export function groupTasks(tasks: Task[]): TaskGroups {
  const byNumber = (a: Task, b: Task) => a.number - b.number;
  return {
    waiting: tasks.filter((task) => task.state === "waiting").sort(byNumber),
    working: tasks.filter((task) => task.state === "running").sort(byNumber),
    queued: tasks.filter((task) => task.state === "queued").sort(byNumber),
  };
}
