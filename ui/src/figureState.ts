import type { TaskSummary } from "@contract";

export type FigureState = "idle" | "working" | "typing";

export function figureState(tasks: TaskSummary[], typing: boolean): FigureState {
  if (typing) {
    return "typing";
  }
  if (tasks.some((task) => task.state === "running" || task.state === "waiting")) {
    return "working";
  }
  return "idle";
}

export interface WorkerDot {
  taskId: string;
  kind: "running" | "waiting" | "queued";
  angle: number;
  radius: number;
}

export function workerDots(tasks: TaskSummary[], cap = 8): WorkerDot[] {
  const active = tasks.filter(
    (task) => task.state === "running" || task.state === "waiting" || task.state === "queued",
  );
  const shown = active.slice(0, cap);
  return shown.map((task, index) => ({
    taskId: task.id,
    kind: task.state as WorkerDot["kind"],
    angle: (index / shown.length) * Math.PI * 2,
    radius: task.state === "queued" ? 3.5 : 4.5,
  }));
}
