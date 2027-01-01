import { useState } from "react";

import type { ComputerProblem, UpdatedComputer } from "@contract";

import { updateComputer } from "./ipc";
import { CommandToRun } from "./SettingsControls";
import { commandThereIntro, startAgainNote, updatedText, updateThereNote, updatingThereNote } from "./updateThere";
import { useBusyAction } from "./useBusyAction";

interface UpdateThereProps {
  address: string;
  name: string;
  problem: ComputerProblem | null;
  isNew?: boolean;
}

export function UpdateThere({ address, name, problem, isNew = false }: UpdateThereProps) {
  const [updated, setUpdated] = useState<UpdatedComputer | null>(null);
  const reported = JSON.stringify(problem);
  const [lastReported, setLastReported] = useState(reported);
  if (reported !== lastReported) {
    setLastReported(reported);
    if (problem?.versionsDiffer) {
      setUpdated(null);
    }
  }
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
  const notUpdated = updated?.problem;
  const way = (notUpdated ?? problem)?.update;
  return (
    <>
      {error && <div className="settings-error">{error}</div>}
      {notUpdated && notUpdated.message !== problem?.message && (
        <div className="settings-error" role="alert">
          {notUpdated.message}
        </div>
      )}
      {notUpdated?.command && notUpdated.command !== problem?.command && <CommandToRun command={notUpdated.command} />}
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
