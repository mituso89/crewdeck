import { type FormEvent, useState } from "react";

import type { ComputerView } from "@contract";

import {
  addComputerCopy,
  agentsText,
  computerChip,
  computerSentence,
  computersIntro,
  matchingNames,
  missingText,
  publicHostText,
} from "./computers";
import { SettingsRow } from "./SettingsControls";
import { useBusyAction } from "./useBusyAction";
import type { ComputerActions, NotAdded } from "./useComputers";

function CommandToRun({ command }: { command: string }) {
  return (
    <div className="signin-help">
      Run this in a terminal:
      <code className="command-pill">{command}</code>
      <button type="button" className="copy-btn" onClick={() => void navigator.clipboard.writeText(command)}>
        Copy
      </button>
    </div>
  );
}

export function ComputerRow({ computer, actions }: { computer: ComputerView; actions: ComputerActions }) {
  const [removing, setRemoving] = useState(false);
  const { busy, error, setError, run } = useBusyAction();
  const { connection, name } = computer;
  const chip = computerChip(computer);
  const missing = connection.kind === "connected" ? missingText(connection.about) : null;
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
      sentence={
        removing
          ? "This closes the connection and takes the computer out of this list. Nothing changes on that computer."
          : computerSentence(computer)
      }
      error={error}
      control={
        removing ? (
          <>
            <button type="button" className="btn ghost" disabled={busy} onClick={keep}>
              Keep
            </button>
            <button
              type="button"
              className="btn danger"
              disabled={busy}
              onClick={() => run(() => actions.remove(computer.id), keep)}
            >
              {busy ? "Removing..." : "Remove"}
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn ghost"
              aria-label={`Check ${name} again`}
              disabled={busy || connection.kind === "connecting"}
              onClick={() => run(() => actions.check(computer.id), () => undefined)}
            >
              Check again
            </button>
            <button type="button" className="btn ghost" aria-label={`Remove ${name}`} onClick={() => setRemoving(true)}>
              Remove
            </button>
          </>
        )
      }
    >
      {!removing && connection.kind === "connected" && (
        <div className="computer-agents">{agentsText(connection.about)}</div>
      )}
      {!removing && missing && <div className="agent-warning">{missing}</div>}
      {!removing && connection.kind === "notConnected" && connection.problem.command && (
        <CommandToRun command={connection.problem.command} />
      )}
      {!removing && connection.kind !== "connecting" && connection.publicHost && (
        <div className="agent-warning">{publicHostText(connection.publicHost)}</div>
      )}
    </SettingsRow>
  );
}

export function AddComputerRow({ actions }: { actions: ComputerActions }) {
  const [address, setAddress] = useState("");
  const [notAdded, setNotAdded] = useState<NotAdded | null>(null);
  const { busy, error, setError, run } = useBusyAction();
  const names = matchingNames(actions.names, address);
  const change = (next: string) => {
    setAddress(next);
    setNotAdded(null);
    setError(null);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    setNotAdded(null);
    run(
      async () => {
        const found = await actions.add(address);
        setNotAdded(found);
        if (!found) {
          setAddress("");
        }
      },
      () => undefined,
    );
  };
  return (
    <SettingsRow title={addComputerCopy.title} sentence={addComputerCopy.sentence}>
      <form className="service-key-form" aria-label="New computer" onSubmit={submit}>
        <div className="service-key-fields">
          <input
            className="settings-input"
            value={address}
            placeholder="SSH address, such as mac-mini"
            aria-label="SSH address of the computer"
            autoComplete="off"
            spellCheck={false}
            disabled={busy}
            onChange={(event) => change(event.target.value)}
          />
          <button type="submit" className="btn primary" disabled={busy || !address.trim()}>
            {busy ? "Connecting..." : "Add"}
          </button>
        </div>
        {names.length > 0 && !busy && (
          <div className="computer-names" role="group" aria-label="Names from your SSH settings">
            From your SSH settings:
            {names.map((name) => (
              <button key={name} type="button" className="btn ghost small" onClick={() => change(name)}>
                {name}
              </button>
            ))}
          </div>
        )}
        {error && <div className="settings-error">{error}</div>}
        {notAdded && (
          <div role="alert">
            <div className="settings-error">{notAdded.problem.message}</div>
            {notAdded.problem.command && <CommandToRun command={notAdded.problem.command} />}
            {notAdded.publicHost && <div className="agent-warning">{publicHostText(notAdded.publicHost)}</div>}
          </div>
        )}
      </form>
    </SettingsRow>
  );
}

export function ComputersSection({ actions }: { actions: ComputerActions }) {
  const { list, error } = actions;
  return (
    <>
      <p className="settings-intro">{computersIntro}</p>
      {error && <div className="settings-error">{error}</div>}
      {list?.length === 0 && <div className="settings-row quiet-row">No other computers added yet</div>}
      {list?.map((computer) => (
        <ComputerRow key={computer.id} computer={computer} actions={actions} />
      ))}
      <AddComputerRow actions={actions} />
    </>
  );
}
