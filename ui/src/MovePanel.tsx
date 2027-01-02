import { type ReactNode, useEffect, useState } from "react";

import type { MovedAnswer, MovedFile, MovePlace, MovePreview, RepoVisibility } from "@contract";

import { errorText } from "./ipc";
import { destinationName, fittingPlaces, type LookedMove, type MoveDestination, type ReadyMove, THIS_COMPUTER } from "./moving";
import { SettingsSelect } from "./SettingsControls";
import { useIsMounted } from "./useIsMounted";
import { visibleString, VisibleText } from "./VisibleText";

const VISIBILITY: Record<RepoVisibility, { text: string; warns: boolean }> = {
  public: { text: "Public: everyone on the internet can read what you send.", warns: true },
  private: { text: "Private: only people with access to the repository can read it.", warns: false },
  internal: { text: "Internal: everyone in the organization can read it.", warns: true },
  unknown: {
    text: "crewdeck could not find out whether this repository is public. If it is, everyone can read what you send.",
    warns: true,
  },
};

const WORK_CHANGED =
  "The work changed after you looked at it. Nothing was sent, and the crewmate is now stopped.";

const WAITS_FOR_COPY = "Making sure the copy has it…";

export function fileSize(bytes: number): string {
  if (bytes < 1000) {
    return `${bytes} B`;
  }
  return bytes < 1_000_000 ? `${Math.round(bytes / 1000)} KB` : `${(bytes / 1_000_000).toFixed(1)} MB`;
}

export function AnswerList({ answers }: { answers: MovedAnswer[] }) {
  return (
    <ul className="move-list">
      {answers.map((answer, index) => (
        <li key={index}>
          <VisibleText text={answer.question} />: <VisibleText text={answer.answer} />
          {answer.note && (
            <span className="faint">
              {" "}
              (<VisibleText text={answer.note} />)
            </span>
          )}
        </li>
      ))}
    </ul>
  );
}

function Lines({ lines }: { lines: string[] }) {
  return (
    <ul className="move-list long">
      {lines.map((line, index) => (
        <li key={index}>
          <VisibleText text={line} />
        </li>
      ))}
    </ul>
  );
}

function Row({ name, children }: { name: string; children: ReactNode }) {
  return (
    <>
      <dt>{name}</dt>
      <dd>{children}</dd>
    </>
  );
}

function fileLine(file: MovedFile): string {
  return `${file.name} (${fileSize(file.sizeBytes)})`;
}

function GithubRows({ preview }: { preview: MovePreview }) {
  if (!preview.github) {
    return null;
  }
  const visibility = VISIBILITY[preview.github.visibility];
  return (
    <>
      <Row name="Goes to">
        <span className="mono">{preview.github.repo}</span>
        <div className={visibility.warns ? "unfinished" : "faint"}>{visibility.text}</div>
      </Row>
      <Row name="Stored as">
        <span className="mono">{preview.github.reference}</span>
        <div className="faint">Not a branch, and it never touches {preview.base}.</div>
      </Row>
    </>
  );
}

interface PlaceRowsProps {
  name: string;
  side: "here" | "there";
  places: MovePlace[];
  chosen: string | null;
  onChoose: (projectId: string) => void;
}

function PlaceRows({ name, side, places, chosen, onChoose }: PlaceRowsProps) {
  const fitting = fittingPlaces(places);
  const label = (place: MovePlace) => `${visibleString(place.name)} (${visibleString(place.path)})`;
  return (
    <>
      <Row name="Goes to">
        {name}
        <div className="faint">Through the SSH connection. Nothing is stored on a code host.</div>
      </Row>
      <Row name={`Project ${side}`}>
        {fitting.length === 1 && label(fitting[0])}
        {fitting.length > 1 && (
          <SettingsSelect value={chosen ?? ""} ariaLabel="Project that takes the task" onChange={onChoose}>
            {fitting.map((place) => (
              <option key={place.projectId} value={place.projectId}>
                {label(place)}
              </option>
            ))}
          </SettingsSelect>
        )}
        {places.length === 0 && (
          <div className="unfinished">
            No project {side} has the commits that this work starts from. Add the project {side}, or pull its newest
            commits, then look again.
          </div>
        )}
        {fitting.length === 0 &&
          places.map((place) => (
            <div className="unfinished" key={place.projectId}>
              {label(place)}: <VisibleText text={place.problem ?? ""} />
            </div>
          ))}
      </Row>
    </>
  );
}

function PreviewRows({ preview, children }: { preview: MovePreview; children: ReactNode }) {
  return (
    <dl className="record-grid" aria-label="What is sent">
      {children}
      <Row name="Title">
        <VisibleText text={preview.title} />
      </Row>
      <Row name="Brief">
        <div className="move-text">
          <VisibleText text={preview.brief || "No brief recorded."} keep={"\n\t"} />
        </div>
      </Row>
      {preview.report && (
        <Row name="Last report">
          <div className="move-text">
            <VisibleText text={preview.report} keep={"\n\t"} />
          </div>
        </Row>
      )}
      {preview.answers.length > 0 && (
        <Row name="Your answers">
          <AnswerList answers={preview.answers} />
        </Row>
      )}
      <Row name="Commits">
        {preview.commits.length > 0 ? (
          <ul className="move-list long messages">
            {preview.commits.map((message, index) => (
              <li key={index}>
                <VisibleText text={message} keep={"\n\t"} />
              </li>
            ))}
          </ul>
        ) : (
          <span className="faint">None yet</span>
        )}
        {preview.unfinished && (
          <div className="unfinished">Edits that are not committed are sent too, as one extra commit.</div>
        )}
      </Row>
      {preview.files.length > 0 && (
        <Row name="Changed files">
          <Lines lines={preview.files} />
        </Row>
      )}
      {preview.earlierFiles.length > 0 && (
        <Row name="Earlier files">
          <div className="unfinished">
            The changes above do not show these files, but earlier commits hold them, so they are sent too.
          </div>
          <Lines lines={preview.earlierFiles} />
        </Row>
      )}
      {preview.attachments.length > 0 && (
        <Row name="Attached">
          <Lines lines={preview.attachments.map(fileLine)} />
        </Row>
      )}
      {preview.leftOut.length > 0 && (
        <Row name="Left out">
          <Lines lines={preview.leftOut.map((file) => `${file.name}: ${file.reason}`)} />
        </Row>
      )}
      <Row name="Not moved">
        The agent's conversation, remembered commands, directions, keys, and files that Git ignores, such as .env.
        {preview.ignoredFiles && (
          <div className="unfinished">
            The task folder holds files that Git ignores. They are deleted with the folder when the task moves.
          </div>
        )}
      </Row>
    </dl>
  );
}

interface MovePanelProps {
  destination: MoveDestination;
  here: string | null;
  crewStopped: boolean;
  waitsForCopy: boolean;
  load: () => Promise<LookedMove>;
  onMove: (version: string | null, projectId: string | null) => Promise<ReadyMove | null>;
  keeping: { target: string; keep: () => Promise<void> } | null;
  onLateResult: (text: string) => void;
  onCancel: () => void;
}

function firstFitting(places: MovePlace[] | null): string | null {
  return fittingPlaces(places ?? [])[0]?.projectId ?? null;
}

export function MovePanel({
  destination,
  here,
  crewStopped,
  waitsForCopy,
  load,
  onMove,
  keeping,
  onLateResult,
  onCancel,
}: MovePanelProps) {
  const [view, setView] = useState<LookedMove | null>(null);
  const [projectId, setProjectId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [moving, setMoving] = useState(false);
  const [changed, setChanged] = useState(false);
  const [attempt, setAttempt] = useState(0);
  const isMounted = useIsMounted();

  useEffect(() => {
    let current = true;
    load()
      .then((next) => {
        if (current) {
          setView(next);
          setProjectId(next.kind === "ready" ? firstFitting(next.places) : null);
        }
      })
      .catch((cause: unknown) => {
        if (current) {
          setError(errorText(cause));
        }
      });
    return () => {
      current = false;
    };
  }, [load, attempt]);

  const lookAgain = () => {
    setView(null);
    setChanged(false);
    setError(null);
    setAttempt((count) => count + 1);
  };
  const move = () => {
    if (!view || moving) {
      return;
    }
    setMoving(true);
    setError(null);
    onMove(view.kind === "ready" ? view.preview.version : null, projectId)
      .then((next) => {
        if (!next) {
          return;
        }
        if (isMounted()) {
          setView(next);
          setProjectId((chosen) =>
            fittingPlaces(next.places ?? []).some((place) => place.projectId === chosen) ? chosen : firstFitting(next.places),
          );
          setChanged(true);
        } else {
          onLateResult(`${WORK_CHANGED} Press Move to a computer to look again.`);
        }
      })
      .catch((cause: unknown) => {
        if (isMounted()) {
          setView(null);
          setError(errorText(cause));
        } else {
          onLateResult(errorText(cause));
        }
      })
      .finally(() => setMoving(false));
  };

  const keep = () => {
    if (!keeping || moving) {
      return;
    }
    setMoving(true);
    keeping
      .keep()
      .catch((cause: unknown) => setError(errorText(cause)))
      .finally(() => setMoving(false));
  };

  const stopped = changed || crewStopped;
  const name = destinationName(destination, view);
  const place = here ?? THIS_COMPUTER;
  const side = name === THIS_COMPUTER ? "here" : "there";
  const keepLabel = here === null ? "Keep it here" : `Keep it on ${here}`;
  const fits = view?.kind !== "ready" || view.places === null || projectId !== null;

  return (
    <>
      <div
        key={view?.kind === "ready" ? view.preview.version : ""}
        className="record-body move"
        aria-busy={view === null && error === null}
      >
        {error && (
          <div className="move-error" role="alert">
            {error}
          </div>
        )}
        {error && keeping && (
          <p className="move-lead">
            Before you press {keepLabel}, look on {keeping.target} if you can. If the task is open there too, both computers
            would work on it.
          </p>
        )}
        {!error && !view && (
          <div className="record-empty">{waitsForCopy ? WAITS_FOR_COPY : "Looking at what would be sent…"}</div>
        )}
        {view?.kind === "arrived" && (
          <p className="move-lead">
            This task already reached <span className={view.key === null ? "mono" : undefined}>{view.where}</span>
            {view.key !== null && (
              <>
                , where it is <span className="mono">{view.key}</span>
              </>
            )}
            , but it is not closed on {place} yet. Finish the move to close it.
          </p>
        )}
        {view?.kind === "ready" && (
          <>
            {changed && (
              <p className="move-changed" role="alert">
                {WORK_CHANGED}{fits && ` Read what would be sent now, then press Move to ${name} again.`}
              </p>
            )}
            <p className="move-lead">
              Nothing has been sent yet. Moving {!stopped && "stops the crewmate, "}sends the following to {name} and
              closes the task on {place}.{" "}
              {destination.kind === "github"
                ? "You then open it from Moved tasks on the other one."
                : `It goes on ${side} by itself, with a new number.`}
              {stopped &&
                " The crewmate is stopped, and it stays stopped if you press Not now; ask the assistant to go on with the task."}
            </p>
            <PreviewRows preview={view.preview}>
              {view.places === null ? (
                <GithubRows preview={view.preview} />
              ) : (
                <PlaceRows name={name} side={side} places={view.places} chosen={projectId} onChoose={setProjectId} />
              )}
            </PreviewRows>
          </>
        )}
      </div>
      <div className="acts record-acts">
        <button type="button" className="btn ghost" disabled={moving} onClick={onCancel}>
          Not now
        </button>
        <span style={{ flex: 1 }} />
        {error && keeping && (
          <button type="button" className="btn secondary" disabled={moving} onClick={keep}>
            {keepLabel}
          </button>
        )}
        {(error || !fits) && (
          <button type="button" className="btn secondary" disabled={moving} onClick={lookAgain}>
            Look again
          </button>
        )}
        {view && fits && (
          <button type="button" className="btn primary" disabled={moving} onClick={move}>
            {moving ? (waitsForCopy ? WAITS_FOR_COPY : "Moving…") : view.kind === "arrived" ? "Finish the move" : `Move to ${name}`}
          </button>
        )}
      </div>
    </>
  );
}
