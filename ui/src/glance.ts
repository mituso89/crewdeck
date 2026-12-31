import type { TaskSummary, TaskEvent, TaskRecord } from "@contract";

import { eventWords } from "./events";
import { builderSession, isFinished, workerLine } from "./record";

export const GLANCE_DELAY_MS = 350;

export type GlanceSource = "row" | "worker";

export interface GlanceLine {
  text: string;
  atMs: number | null;
}

export function glanceLatest(task: TaskSummary, record: TaskRecord | null, activity: TaskEvent[]): GlanceLine | null {
  if (record && record.task.id === task.id) {
    if (!isFinished(task.state)) {
      for (let index = record.events.length - 1; index >= 0; index -= 1) {
        const event = record.events[index];
        if (event.kind.type === "stateChanged") {
          break;
        }
        if (event.kind.type === "statusReported") {
          return { text: event.kind.reason, atMs: event.atMs };
        }
      }
    }
    return { text: workerLine(record), atMs: null };
  }
  for (let index = activity.length - 1; index >= 0; index -= 1) {
    const event = activity[index];
    if (event.taskId === task.id) {
      return { text: eventWords(event), atMs: event.atMs };
    }
  }
  return null;
}

export function glanceWorker(record: TaskRecord | null): string | null {
  const session = record ? builderSession(record) : null;
  return session ? `${session.agent} · ${session.usedModel ?? session.model}` : null;
}

export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

const GAP = 12;
const MARGIN = 8;

function clamp(value: number, low: number, high: number): number {
  return Math.max(low, Math.min(value, Math.max(low, high)));
}

export function placeGlance(
  anchor: Box,
  size: { width: number; height: number },
  view: { width: number; height: number },
  source: GlanceSource,
): { left: number; top: number } {
  const rightHalf = anchor.left + anchor.width / 2 > view.width / 2;
  const before = source === "row" ? rightHalf : !rightHalf;
  const left = before ? anchor.left - GAP - size.width : anchor.left + anchor.width + GAP;
  const top = anchor.top + anchor.height / 2 - size.height / 2;
  return {
    left: clamp(left, MARGIN, view.width - size.width - MARGIN),
    top: clamp(top, MARGIN, view.height - size.height - MARGIN),
  };
}
