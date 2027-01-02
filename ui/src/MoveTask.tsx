import { useCallback, useContext, useState } from "react";

import type { OtherComputer, TaskRecord } from "@contract";

import { useCore } from "./core";
import { keepMovingTask, lookAtMove, moveToComputer } from "./ipc";
import { MovePanel } from "./MovePanel";
import {
  type LookedMove,
  type MoveChoice,
  moveChoices,
  type MoveDestination,
  type ReadyMove,
  THIS_COMPUTER,
  unfinishedMove,
} from "./moving";
import { OthersContext, seenText } from "./others";
import { keptReceipt, movedReceipt, movedToReceipt } from "./receipt";
import { useWaitsForCopy } from "./useWaitsForCopy";

interface ChoiceRowProps {
  title: string;
  sentence: string;
  disabled?: boolean;
  onChoose: () => void;
}

function ChoiceRow({ title, sentence, disabled = false, onChoose }: ChoiceRowProps) {
  return (
    <button type="button" className="move-choice" disabled={disabled} onClick={onChoose}>
      <span className="move-choice-title">{title}</span>
      <span className="faint">{sentence}</span>
    </button>
  );
}

interface MoveChoicesProps {
  choices: MoveChoice[];
  now: number;
  onChoose: (destination: MoveDestination) => void;
  onCancel: () => void;
}

function MoveChoices({ choices, now, onChoose, onCancel }: MoveChoicesProps) {
  return (
    <>
      <div className="record-body move">
        <p className="move-lead">Where should this task go on? You see everything that is sent before it moves.</p>
        <div className="move-choices" role="group" aria-label="Where to move the task">
          {choices.map(({ id, name, awaySinceMs }) => (
            <ChoiceRow
              key={id ?? ""}
              title={id === null ? "This computer" : name}
              sentence={
                awaySinceMs === null
                  ? "Straight through the SSH connection. The task goes on there at once."
                  : `Out of reach since ${seenText(awaySinceMs, now)}.`
              }
              disabled={awaySinceMs !== null}
              onChoose={() => onChoose({ kind: "computer", id, name })}
            />
          ))}
          <ChoiceRow
            title="Through GitHub"
            sentence="For a computer that is off or not in this list. The task waits on GitHub until you open it there."
            onChoose={() => onChoose({ kind: "github" })}
          />
        </div>
      </div>
      <div className="acts record-acts">
        <button type="button" className="btn ghost" onClick={onCancel}>
          Not now
        </button>
      </div>
    </>
  );
}

interface MoveTaskProps {
  record: TaskRecord;
  taskKey: string;
  computer: OtherComputer | null;
  now: number;
  onMoved: (text: string) => void;
  onTried: () => void;
  onLateResult: (text: string) => void;
  onCancel: () => void;
}

export function MoveTask({ record, taskKey, computer, now, onMoved, onTried, onLateResult, onCancel }: MoveTaskProps) {
  const core = useCore();
  const choices = moveChoices(useContext(OthersContext).list, computer);
  const unfinished = unfinishedMove(record);
  const [chosen, setChosen] = useState<MoveDestination | null>(
    () => unfinished ?? (choices.length === 0 ? { kind: "github" } : null),
  );
  const taskId = record.task.id;
  const from = computer?.id ?? null;
  const waitsForCopy = useWaitsForCopy(taskId);

  const load = useCallback(async (): Promise<LookedMove> => {
    if (chosen?.kind !== "computer") {
      const view = await core.movePreview(taskId);
      return view.kind === "ready"
        ? { ...view, places: null }
        : { kind: "arrived", where: view.repo, key: null };
    }
    const view = await lookAtMove({ taskId, from, to: chosen.id });
    return view.kind === "ready" ? view : { kind: "arrived", where: view.computer, key: view.key };
  }, [chosen, core, from, taskId]);

  const move = async (version: string | null, projectId: string | null): Promise<ReadyMove | null> => {
    try {
      if (chosen?.kind !== "computer") {
        const result = await core.moveTask({ taskId, version });
        if (result.kind === "changed") {
          return { kind: "ready", preview: result.preview, places: null };
        }
        onMoved(movedReceipt(taskKey));
        return null;
      }
      const result = await moveToComputer({ route: { taskId, from, to: chosen.id }, version, projectId });
      if (result.kind === "changed") {
        return { kind: "ready", preview: result.preview, places: result.places };
      }
      onMoved(movedToReceipt(taskKey, result.computer, result.key));
      return null;
    } finally {
      onTried();
    }
  };

  const keep = async () => {
    try {
      await keepMovingTask({ taskId, from, to: null });
      onMoved(keptReceipt(taskKey, computer?.name ?? THIS_COMPUTER));
      onCancel();
    } finally {
      onTried();
    }
  };

  if (chosen === null) {
    return <MoveChoices choices={choices} now={now} onChoose={setChosen} onCancel={onCancel} />;
  }
  return (
    <MovePanel
      destination={chosen}
      here={computer?.name ?? null}
      crewStopped={record.sessions.every((session) => session.state === "closed")}
      waitsForCopy={waitsForCopy}
      load={load}
      onMove={move}
      keeping={unfinished?.kind === "computer" ? { target: unfinished.name, keep } : null}
      onLateResult={onLateResult}
      onCancel={onCancel}
    />
  );
}
