import { useState } from "react";

import type { OtherComputer, Project, WaitingMessage } from "@contract";

import { computerName, waitingNote, waitingTitle } from "./runsOn";
import { clockTime } from "./thread";
import { useBusyAction } from "./useBusyAction";
import type { WaitingMessagesView } from "./useWaitingMessages";

interface RowProps {
  message: WaitingMessage;
  project: string;
  computer: string;
  onCancel: (message: WaitingMessage) => Promise<void>;
}

function WaitingRow({ message, project, computer, onCancel }: RowProps) {
  const { busy, error, run } = useBusyAction();
  const note = waitingNote(message, computer);
  const shown = message.text || message.files.join(", ");
  return (
    <li className="waiting-message">
      <div className="waiting-message-main">
        <div className="waiting-message-to">
          {project} on {computer}, {clockTime(message.createdAtMs)}
        </div>
        <div className="waiting-message-text" title={shown}>
          {shown}
        </div>
        {message.text && message.files.length > 0 && (
          <div className="waiting-message-to">With {message.files.join(", ")}</div>
        )}
        {note && <div className="waiting-message-note">{note}</div>}
        {error && <div className="settings-error">{error}</div>}
      </div>
      <button
        type="button"
        className="btn ghost small"
        aria-label={`Cancel the message: ${shown}`}
        disabled={busy}
        onClick={() => run(() => onCancel(message), () => undefined)}
      >
        {message.problem ? "Remove" : "Cancel"}
      </button>
    </li>
  );
}

interface WaitingMessagesProps {
  waiting: WaitingMessagesView;
  computers: OtherComputer[];
  projects: Project[];
}

export function WaitingMessages({ waiting, computers, projects }: WaitingMessagesProps) {
  const [open, setOpen] = useState(false);
  const { list, error, cancel } = waiting;
  if (list.length === 0) {
    return error === null ? null : (
      <div className="waiting-messages">
        <div className="settings-error">The messages that wait could not be read: {error}</div>
      </div>
    );
  }
  return (
    <div className="waiting-messages">
      {open && (
        <ul className="waiting-message-list" aria-label="Messages that wait">
          {list.map((message) => (
            <WaitingRow
              key={message.id}
              message={message}
              project={projects.find(({ id }) => id === message.projectId)?.name ?? "A removed project"}
              computer={computerName(computers, message.computerId)}
              onCancel={cancel}
            />
          ))}
        </ul>
      )}
      <button
        type="button"
        className={list.some(({ problem }) => problem) ? "waiting-toggle hot" : "waiting-toggle"}
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        {waitingTitle(list, computers)}
      </button>
    </div>
  );
}
