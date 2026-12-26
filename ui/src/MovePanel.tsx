import { type ReactNode, useEffect, useState } from "react";

import type { MovedAnswer, MovedFile, MovePreview, MoveView, RepoVisibility } from "@contract";

import { errorText } from "./ipc";
import { useIsMounted } from "./useIsMounted";
import { VisibleText } from "./VisibleText";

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

function PreviewRows({ preview }: { preview: MovePreview }) {
  const visibility = VISIBILITY[preview.visibility];
  return (
    <dl className="record-grid" aria-label="What is sent to GitHub">
      <Row name="Goes to">
        <span className="mono">{preview.repo}</span>
        <div className={visibility.warns ? "unfinished" : "faint"}>{visibility.text}</div>
      </Row>
      <Row name="Stored as">
        <span className="mono">{preview.reference}</span>
        <div className="faint">Not a branch, and it never touches {preview.base}.</div>
      </Row>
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
          <ul className="move-list">
            {preview.commits.map((message, index) => (
              <li key={index}>
                <div className="move-text">
                  <VisibleText text={message} keep={"\n\t"} />
                </div>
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
  crewStopped: boolean;
  load: () => Promise<MoveView>;
  onMove: (version: string | null) => Promise<MovePreview | null>;
  onLateResult: (text: string) => void;
  onCancel: () => void;
}

export function MovePanel({ crewStopped, load, onMove, onLateResult, onCancel }: MovePanelProps) {
  const [view, setView] = useState<MoveView | null>(null);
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
    onMove(view.kind === "ready" ? view.preview.version : null)
      .then((preview) => {
        if (!preview) {
          return;
        }
        if (isMounted()) {
          setView({ kind: "ready", preview });
          setChanged(true);
        } else {
          onLateResult(`${WORK_CHANGED} Press Move to look again.`);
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

  const stopped = changed || crewStopped;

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
        {!error && !view && <div className="record-empty">Looking at what would be sent…</div>}
        {view?.kind === "sent" && (
          <p className="move-lead">
            This task already reached <span className="mono">{view.repo}</span>, but crewdeck was stopped before it could
            close it here. Finish the move to close it on this computer.
          </p>
        )}
        {view?.kind === "ready" && (
          <>
            {changed && (
              <p className="move-changed" role="alert">
                {WORK_CHANGED} Read what would be sent now, then press Move to GitHub again.
              </p>
            )}
            <p className="move-lead">
              Nothing has been sent yet. Moving {!stopped && "stops the crewmate, "}sends the following to GitHub and
              closes the task on this computer. You then open it from Moved tasks on the other one.
              {stopped &&
                " The crewmate is stopped, and it stays stopped if you press Not now; ask the assistant to go on with the task here."}
            </p>
            <PreviewRows preview={view.preview} />
          </>
        )}
      </div>
      <div className="acts record-acts">
        <button type="button" className="btn ghost" disabled={moving} onClick={onCancel}>
          Not now
        </button>
        <span style={{ flex: 1 }} />
        {error && (
          <button type="button" className="btn secondary" onClick={lookAgain}>
            Look again
          </button>
        )}
        {view && (
          <button type="button" className="btn primary" disabled={moving} onClick={move}>
            {moving ? "Moving…" : view.kind === "sent" ? "Finish the move" : "Move to GitHub"}
          </button>
        )}
      </div>
    </>
  );
}
