import type { TaskSummary } from "@contract";

import { figureState, workerDots } from "./figureState";
import type { GlanceProps } from "./TaskGlance";

interface FigureProps {
  tasks: TaskSummary[];
  typing: boolean;
  dimmed: boolean;
  covered: boolean;
  pulseKey: number;
  labelOf: (taskId: string) => string;
  onOpen: (taskId: string) => void;
  glance: (taskId: string) => GlanceProps;
  held: boolean;
}

const TRACK = 92;

export function Figure({ tasks, typing, dimmed, covered, pulseKey, labelOf, onOpen, glance, held }: FigureProps) {
  const state = figureState(tasks, typing);
  const dots = workerDots(tasks);
  return (
    <svg
      className="figure"
      data-state={state}
      width="260"
      height="260"
      viewBox="-120 -120 240 240"
    >
      <defs aria-hidden="true">
        <radialGradient id="crewdeck-halo">
          <stop offset="0" stopColor="#7fdcff" stopOpacity=".22" />
          <stop offset="1" stopColor="#7fdcff" stopOpacity="0" />
        </radialGradient>
      </defs>
      <g className={covered ? "figure-dim dim covered" : dimmed ? "figure-dim dim" : "figure-dim"}>
        <g aria-hidden="true">
          <circle className="haloA" r="70" />
          <circle className="trackA" r="92" />
          <circle className="ringA" r="38" />
          <circle className="coreA" r="5" />
        </g>
        <g className={held ? "orbit held" : "orbit"}>
          {dots.map((dot) => {
            const cx = TRACK * Math.cos(dot.angle);
            const cy = TRACK * Math.sin(dot.angle);
            return (
              <g
                key={dot.taskId}
                className="worker-dot"
                role="button"
                tabIndex={dimmed ? -1 : 0}
                aria-label={`Open ${labelOf(dot.taskId)}`}
                onClick={() => onOpen(dot.taskId)}
                onKeyDown={(event) => {
                  if (event.key === "Enter" || event.key === " ") {
                    event.preventDefault();
                    onOpen(dot.taskId);
                  }
                }}
                {...(dimmed ? {} : glance(dot.taskId))}
              >
                <circle className="worker-hit" cx={cx} cy={cy} r="11" />
                <circle
                  cx={cx}
                  cy={cy}
                  r={dot.radius}
                  fill={
                    dot.kind === "running"
                      ? "var(--accent)"
                      : dot.kind === "waiting"
                        ? "var(--hot)"
                        : "var(--idle)"
                  }
                />
              </g>
            );
          })}
        </g>
      </g>
      {pulseKey > 0 && <circle key={pulseKey} className="pulse" r="38" aria-hidden="true" />}
    </svg>
  );
}
