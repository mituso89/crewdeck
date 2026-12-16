import type { Task } from "@contract";

import { figureState, workerDots } from "./figureState";

interface FigureProps {
  tasks: Task[];
  typing: boolean;
  dimmed: boolean;
  pulseKey: number;
}

const TRACK = 92;

export function Figure({ tasks, typing, dimmed, pulseKey }: FigureProps) {
  const state = figureState(tasks, typing);
  const dots = workerDots(tasks);
  return (
    <svg
      className="figure"
      data-state={state}
      width="260"
      height="260"
      viewBox="-120 -120 240 240"
      aria-hidden="true"
    >
      <defs>
        <radialGradient id="crewdeck-halo">
          <stop offset="0" stopColor="#7fdcff" stopOpacity=".22" />
          <stop offset="1" stopColor="#7fdcff" stopOpacity="0" />
        </radialGradient>
      </defs>
      <g className={dimmed ? "figure-dim dim" : "figure-dim"}>
        <circle className="haloA" r="70" />
        <circle className="trackA" r="92" />
        <circle className="ringA" r="38" />
        <circle className="coreA" r="5" />
        <g className="orbit">
          {dots.map((dot, index) => (
            <circle
              key={index}
              cx={TRACK * Math.cos(dot.angle)}
              cy={TRACK * Math.sin(dot.angle)}
              r={dot.radius}
              fill={
                dot.kind === "running"
                  ? "var(--accent)"
                  : dot.kind === "waiting"
                    ? "var(--hot)"
                    : "var(--idle)"
              }
            />
          ))}
        </g>
      </g>
      {pulseKey > 0 && <circle key={pulseKey} className="pulse" r="38" />}
    </svg>
  );
}
