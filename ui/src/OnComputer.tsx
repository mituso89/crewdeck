import { useContext } from "react";

import type { OtherComputer, TaskEvent } from "@contract";

import { outOfReachText, OthersContext, seenText } from "./others";

interface ComputerTagProps {
  computer: OtherComputer | null;
  now: number;
  brief?: boolean;
}

export function ComputerTag({ computer, now, brief = false }: ComputerTagProps) {
  if (computer === null) {
    return null;
  }
  if (computer.reachable) {
    return (
      <span className="on-computer" title={`On ${computer.name}`}>
        <span className="visually-hidden">on </span>
        {computer.name}
      </span>
    );
  }
  return (
    <span className="on-computer away" title={outOfReachText(computer, now)}>
      <span className="visually-hidden">on </span>
      {brief ? computer.name : `${computer.name}, ${seenText(computer.seenAtMs, now)}`}
    </span>
  );
}

export function OnComputer({ id, now }: { id: string; now: number }) {
  return <ComputerTag computer={useContext(OthersContext).of(id)} now={now} />;
}

export function EventOnComputer({ event, now, brief }: { event: TaskEvent; now: number; brief?: boolean }) {
  return <ComputerTag computer={useContext(OthersContext).ofEvent(event)} now={now} brief={brief} />;
}

export function OutOfReach({ computer, now }: { computer: OtherComputer; now: number }) {
  return (
    <div className="out-of-reach" role="status">
      {outOfReachText(computer, now)}
    </div>
  );
}
