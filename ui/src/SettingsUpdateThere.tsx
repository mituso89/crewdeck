import { useState } from "react";

import type { ComputerProblem, UpdatedComputer } from "@contract";

import { updateComputer } from "./ipc";
import { CommandToRun } from "./SettingsControls";
import { commandThereIntro, startAgainNote, updatedText, updateThereNote, updatingThereNote } from "./updateThere";
import { useBusyAction } from "./useBusyAction";

interface UpdateThereProps {
  address: string;
  name: string;
  update: ComputerProblem["update"];
  isNew?: boolean;
}

export function UpdateThere({ address, name, update, isNew = false }: UpdateThereProps) {
  const [updated, setUpdated] = useState<UpdatedComputer | null>(null);
  const { busy, error, run } = useBusyAction();
  const start = () => {
    setUpdated(null);
    run(async () => setUpdated(await updateComputer({ address })), () => undefined);
  };
  if (updated && updated.kind !== "notUpdated") {
    return (
      <div className="update-there" role="status">
        {updatedText(updated, name, isNew)}
      </div>
    );
  }
  const problem = updated?.problem;
  const way = problem ? problem.update : update;
  return (
    <>
      {error && <div className="settings-error">{error}</div>}
      {problem && (
        <div className="settings-error" role="alert">
          {problem.message}
        </div>
      )}
      {(busy || way?.kind === "button") && (
        <div className="update-there">
          <button
            type="button"
            className="btn secondary"
            aria-label={`Update crewdeck on ${name}`}
            disabled={busy}
            onClick={start}
          >
            {busy ? "Updating there..." : "Update there"}
          </button>
          <span role="status">{busy ? updatingThereNote : updateThereNote}</span>
        </div>
      )}
      {!busy && way?.kind === "command" && (
        <>
          <CommandToRun intro={commandThereIntro(name)} command={way.command} />
          {way.startAgain && <div className="update-there">{startAgainNote}</div>}
        </>
      )}
    </>
  );
}
