import { useState } from "react";

import type { ComputerView, CopyHolder, Missed, TakenOver, TakenOverProject } from "@contract";

import {
  copyProblem,
  copyStatus,
  forgetText,
  heldText,
  heldTitle,
  holdersCopy,
  holderText,
  leftOut,
  liveCopyCopy,
  missedLines,
  missedTitle,
  openTasksText,
  type PlainCopy,
  stillRunsText,
  stoppedText,
  takenOverChip,
  type TakenOverCopy,
  takenOverSentence,
  takeOverText,
} from "./copies";
import { SettingsRow, SwitchControl } from "./SettingsControls";
import { useBusyAction } from "./useBusyAction";
import type { ComputerActions } from "./useComputers";
import { type CopyActions, useCopies } from "./useCopies";

interface LiveCopyProps {
  computer: ComputerView;
  copy: PlainCopy;
  offReason: string | null;
  actions: ComputerActions;
}

export function LiveCopy({ computer, copy, offReason, actions }: LiveCopyProps) {
  const [asking, setAsking] = useState(false);
  const { busy, error, setError, run } = useBusyAction();
  const { id, name, connection } = computer;
  const now = Date.now();
  const status = copyStatus(copy, now);
  const problem = copyProblem(copy);
  const isAway = connection.kind === "notConnected" && copy.kind === "from";
  const stillRuns = isAway && connection.problem.stillRuns;
  const canTakeOver = isAway && !stillRuns && offReason === null;
  const leave = () => {
    setError(null);
    setAsking(false);
  };
  return (
    <div className="live-copy">
      <div className="live-copy-line">
        <div className="live-copy-main">
          <div className="live-copy-title">
            {liveCopyCopy.title}
            {status && <span className={`live-copy-status ${copy.kind}`}>{status}</span>}
          </div>
          <div className="settings-status detail">{liveCopyCopy.sentence}</div>
        </div>
        {canTakeOver && !asking && (
          <button type="button" className="btn primary" aria-label={`Take over ${name}`} onClick={() => setAsking(true)}>
            Take over
          </button>
        )}
        <SwitchControl
          label={`${liveCopyCopy.title}: ${name}`}
          on={copy.kind !== "off"}
          disabled={offReason !== null && copy.kind === "off"}
          onChange={(on) => run(() => actions.setCopy(id, on), leave)}
        />
      </div>
      {stillRuns && offReason === null && <div className="settings-status detail">{stillRunsText(name)}</div>}
      {problem && <div className="agent-warning">{problem}</div>}
      {leftOut(copy).map((text) => (
        <div key={text} className="agent-warning">
          {text}.
        </div>
      ))}
      {canTakeOver && asking && (
        <div className="live-copy-ask" role="group" aria-label={`Take over ${name}?`}>
          <div className="settings-status">{takeOverText(name, copy.copiedAtMs, now)}</div>
          <div className="live-copy-buttons">
            <button type="button" className="btn ghost" disabled={busy} onClick={leave}>
              Not now
            </button>
            <button type="button" className="btn primary" disabled={busy} onClick={() => run(() => actions.takeOver(id), leave)}>
              {busy ? "Taking over..." : "Take over"}
            </button>
          </div>
        </div>
      )}
      {error && <div className="settings-error">{error}</div>}
    </div>
  );
}

interface ProjectFolderProps {
  computerId: string;
  project: TakenOverProject;
  actions: ComputerActions;
}

function ProjectFolder({ computerId, project, actions }: ProjectFolderProps) {
  const { busy, error, run } = useBusyAction();
  const { id, name, folder, origin, tried, problems, wasAt } = project;
  const done = () => undefined;
  return (
    <div className="live-copy" role="group" aria-label={name}>
      <div className="live-copy-line">
        <div className="live-copy-main">
          <div className="live-copy-title">
            {name}
            <span className="live-copy-status">{openTasksText(project)}</span>
          </div>
          <div className="settings-status detail">{folder ?? tried ?? `Was in ${wasAt} there. Choose its folder on this computer.`}</div>
        </div>
        {!folder && (
          <>
            {origin && (
              <button
                type="button"
                className="btn ghost"
                disabled={busy}
                aria-label={`Clone ${name}`}
                onClick={() => run(() => actions.cloneProject(computerId, id), done)}
              >
                {busy ? "Working..." : "Clone into..."}
              </button>
            )}
            <button
              type="button"
              className="btn primary"
              disabled={busy}
              aria-label={`Choose the folder of ${name}`}
              onClick={() => run(() => actions.chooseFolder(computerId, id), done)}
            >
              Choose folder...
            </button>
          </>
        )}
      </div>
      {!folder && problems.length > 0 && (
        <div role="alert">
          {problems.map((problem) => (
            <div key={problem} className="agent-warning">
              {problem}
            </div>
          ))}
          {tried && (
            <button
              type="button"
              className="btn ghost small"
              disabled={busy}
              onClick={() => run(() => actions.goOnWithout(computerId, id, tried), done)}
            >
              Use this folder without them
            </button>
          )}
        </div>
      )}
      {error && <div className="settings-error">{error}</div>}
    </div>
  );
}

function MissedLines({ missed }: { missed: Missed[] }) {
  return (
    <ul>
      {missedLines(missed, Date.now()).map(({ key, label, text }) => (
        <li key={key}>
          <span className="missed-label">{label}</span> {text}
        </li>
      ))}
    </ul>
  );
}

function HeldMessages({ held, address }: { held: Missed[]; address: string }) {
  return (
    <details className="missed-list">
      <summary>{heldTitle(held)}</summary>
      <div className="settings-status detail">{heldText(address)}</div>
      <MissedLines missed={held} />
    </details>
  );
}

export function MissedList({ report }: { report: TakenOver }) {
  if (report.missed.length === 0) {
    return (
      <div className="settings-status detail">
        As far as crewdeck could see when it stopped, everything on the old computer had reached the copy. Look at the task folders there before you
        delete them.
      </div>
    );
  }
  return (
    <details className="missed-list">
      <summary>{missedTitle(report)}</summary>
      <MissedLines missed={report.missed} />
    </details>
  );
}

interface TakenOverRowProps {
  computer: ComputerView;
  copy: TakenOverCopy;
  actions: ComputerActions;
}

function removeTakenOverText(told: boolean, address: string): string {
  const deleted =
    "This deletes the tasks, cards and conversation that were taken over from this computer. The project folders stay.";
  return told ? deleted : `${deleted} The old crewdeck at ${address} has not heard of the take over yet, and will not hear of it after this.`;
}

export function TakenOverRow({ computer, copy, actions }: TakenOverRowProps) {
  const [removing, setRemoving] = useState(false);
  const { busy, error, setError, run } = useBusyAction();
  const { id, name, address } = computer;
  const chip = takenOverChip(copy);
  const keep = () => {
    setError(null);
    setRemoving(false);
  };
  return (
    <SettingsRow
      title={
        <span className="agent-heading">
          <span className="service-key-title">{name}</span>
          <span className={`status-chip ${chip.tone}`}>
            <span className="status-dot" />
            {chip.label}
          </span>
        </span>
      }
      below={
        !removing &&
        copy.projects.map((project) => (
          <ProjectFolder key={project.id} computerId={id} project={project} actions={actions} />
        ))
      }
      sentence={removing ? removeTakenOverText(copy.told, address) : takenOverSentence(copy, address, Date.now())}
      error={error}
      control={
        removing ? (
          <>
            <button type="button" className="btn ghost" disabled={busy} onClick={keep}>
              Keep
            </button>
            <button type="button" className="btn danger" disabled={busy} onClick={() => run(() => actions.remove(id), keep)}>
              {busy ? "Removing..." : "Remove"}
            </button>
          </>
        ) : (
          !copy.notOpenedBecause && (
            <button type="button" className="btn ghost" aria-label={`Remove ${name}`} onClick={() => setRemoving(true)}>
              Remove
            </button>
          )
        )
      }
    >
      {!removing && copy.there && <MissedList report={copy.there} />}
      {!removing && copy.heldMessages.length > 0 && <HeldMessages held={copy.heldMessages} address={address} />}
    </SettingsRow>
  );
}

function HolderLine({ holder, actions }: { holder: CopyHolder; actions: CopyActions }) {
  const [forgetting, setForgetting] = useState(false);
  const { busy, error, setError, run } = useBusyAction();
  const keep = () => {
    setError(null);
    setForgetting(false);
  };
  return (
    <div className="live-copy" role="group" aria-label={holder.name}>
      <div className="live-copy-line">
        <div className="live-copy-main">
          <div className="live-copy-title">{holder.name}</div>
          <div className="settings-status detail">{forgetting ? forgetText(holder.name) : holderText(holder, Date.now())}</div>
        </div>
        {forgetting ? (
          <>
            <button type="button" className="btn ghost" disabled={busy} onClick={keep}>
              Keep
            </button>
            <button type="button" className="btn danger" disabled={busy} onClick={() => run(() => actions.forget(holder.deviceId), keep)}>
              Forget
            </button>
          </>
        ) : (
          <button type="button" className="btn ghost" aria-label={`Forget the copy on ${holder.name}`} onClick={() => setForgetting(true)}>
            Forget this copy
          </button>
        )}
      </div>
      {error && <div className="settings-error">{error}</div>}
    </div>
  );
}

export function CopiesOfThisComputer() {
  const actions = useCopies();
  const { busy, error, run } = useBusyAction();
  const { view } = actions;
  return (
    <>
      {actions.error && <div className="settings-error">{actions.error}</div>}
      {view?.takenOver && (
        <SettingsRow
          title="Another computer took over"
          sentence={stoppedText(view.takenOver, view.earlierWork)}
          error={error}
          control={
            !view.takenOver.stopped && (
              <button type="button" className="btn ghost" disabled={busy} onClick={() => run(actions.closeReport, () => undefined)}>
                Close
              </button>
            )
          }
        >
          <MissedList report={view.takenOver} />
        </SettingsRow>
      )}
      {view && view.holders.length > 0 && (
        <SettingsRow
          title={holdersCopy.title}
          sentence={holdersCopy.sentence}
          below={view.holders.map((holder) => (
            <HolderLine key={holder.deviceId} holder={holder} actions={actions} />
          ))}
        >
          {view.nothingLeaves && <div className="agent-warning">{view.nothingLeaves}.</div>}
        </SettingsRow>
      )}
    </>
  );
}
