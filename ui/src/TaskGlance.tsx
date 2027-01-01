import { type FocusEvent, type PointerEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";

import type { TaskSummary, TaskEvent, TaskRecord } from "@contract";

import { useCore } from "./core";
import { formatAge } from "./events";
import { GLANCE_DELAY_MS, type GlanceSource, glanceLatest, glanceWorker, placeGlance } from "./glance";
import { InlineText } from "./InlineText";
import { OnComputer } from "./OnComputer";
import { recordStatus } from "./record";

export const GLANCE_ID = "task-glance";

export interface GlanceTarget {
  taskId: string;
  source: GlanceSource;
  anchor: Element;
}

export interface GlanceHandlers {
  onPointerEnter: (event: PointerEvent<Element>) => void;
  onPointerLeave: () => void;
  onPointerDown: (event: PointerEvent<Element>) => void;
  onFocus: (event: FocusEvent<Element>) => void;
  onBlur: () => void;
}

export interface GlanceProps extends GlanceHandlers {
  "aria-describedby"?: string;
}

export function useGlance(delayMs = GLANCE_DELAY_MS) {
  const [shown, setShown] = useState<GlanceTarget | null>(null);
  const timer = useRef<number | null>(null);
  const pressed = useRef<Element | null>(null);

  const cancel = useCallback(() => {
    if (timer.current !== null) {
      window.clearTimeout(timer.current);
      timer.current = null;
    }
  }, []);

  const close = useCallback(() => {
    cancel();
    setShown(null);
  }, [cancel]);

  const hide = useCallback(() => {
    pressed.current = null;
    close();
  }, [close]);

  const schedule = useCallback(
    (target: GlanceTarget) => {
      cancel();
      timer.current = window.setTimeout(() => {
        timer.current = null;
        if (target.anchor.isConnected) {
          setShown(target);
        }
      }, delayMs);
    },
    [cancel, delayMs],
  );

  useEffect(() => cancel, [cancel]);

  const bind = useCallback(
    (taskId: string, source: GlanceSource): GlanceHandlers => ({
      onPointerEnter: (event) => schedule({ taskId, source, anchor: event.currentTarget }),
      onPointerLeave: hide,
      onPointerDown: (event) => {
        pressed.current = event.currentTarget;
        close();
      },
      onFocus: (event) => {
        if (pressed.current !== event.currentTarget) {
          schedule({ taskId, source, anchor: event.currentTarget });
        }
      },
      onBlur: close,
    }),
    [schedule, hide, close],
  );

  return { shown, bind, hide };
}

interface TaskGlanceProps {
  task: TaskSummary;
  taskKey: string;
  projectName: string;
  source: GlanceSource;
  anchor: Element;
  activity: TaskEvent[];
  version: unknown;
  now: number;
  withTester: boolean;
  onClose: () => void;
}

export function TaskGlance({
  task,
  taskKey,
  projectName,
  source,
  anchor,
  activity,
  version,
  now,
  withTester,
  onClose,
}: TaskGlanceProps) {
  const { taskRecord } = useCore();
  const ref = useRef<HTMLDivElement>(null);
  const [record, setRecord] = useState<TaskRecord | null>(null);

  useEffect(() => {
    let live = true;
    taskRecord(task.id)
      .then((next) => {
        if (live) {
          setRecord(next);
        }
      })
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [task.id, version, taskRecord]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose]);

  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) {
      return;
    }
    if (!anchor.isConnected) {
      onClose();
      return;
    }
    const rect = element.getBoundingClientRect();
    const place = placeGlance(
      anchor.getBoundingClientRect(),
      { width: rect.width, height: rect.height },
      { width: window.innerWidth, height: window.innerHeight },
      source,
    );
    element.style.left = `${place.left}px`;
    element.style.top = `${place.top}px`;
    element.style.visibility = "visible";
  });

  const status = recordStatus(task.state, withTester);
  const latest = glanceLatest(task, record, activity);
  const worker = glanceWorker(record);
  return (
    <div ref={ref} id={GLANCE_ID} className="glance" role="tooltip" style={{ visibility: "hidden" }}>
      <div className="glance-head">
        <span className="key">{taskKey}</span>
        <OnComputer id={task.id} now={now} />
        <span className={`kind state ${status.tone}`}>{status.label}</span>
      </div>
      <div className="glance-title">{task.title}</div>
      <dl className="glance-grid">
        <dt>Project</dt>
        <dd>{projectName}</dd>
        <dt>Latest</dt>
        <dd>
          {latest ? (
            <>
              <InlineText text={latest.text} />
              {latest.atMs !== null && <span className="glance-age">{formatAge(now - latest.atMs)}</span>}
            </>
          ) : (
            <span className="faint">Nothing yet</span>
          )}
        </dd>
        {source === "worker" && (
          <>
            <dt>Worker</dt>
            <dd className="mono">{worker ?? <span className="faint">{record ? "None yet" : "…"}</span>}</dd>
          </>
        )}
      </dl>
    </div>
  );
}
