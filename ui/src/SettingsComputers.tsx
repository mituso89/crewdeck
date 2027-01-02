import { type FormEvent, useState } from "react";

import type { AppSwitch, ComputerView, SettingsView } from "@contract";

import {
  addComputerCopy,
  agentsText,
  computerChip,
  computerSentence,
  computersIntro,
  letComputersInCopy,
  letComputersInNoteFor,
  matchingNames,
  missingText,
  publicHostText,
  removeComputerText,
} from "./computers";
import type { PlainCopy } from "./copies";
import { CommandToRun, SettingsRow, SwitchControl } from "./SettingsControls";
import { CopiesOfThisComputer, LiveCopy, TakenOverRow } from "./SettingsCopies";
import { RemoteAccessOff } from "./SettingsRemoteAccess";
import { SignInsThere } from "./SettingsRunsOn";
import { UpdateThere } from "./SettingsUpdateThere";
import { useBusyAction } from "./useBusyAction";
import type { ComputerActions, NotAdded } from "./useComputers";

interface LetComputersInProps {
  view: Pick<SettingsView, "letComputersIn">;
  offReason: string | null;
  onSwitch: (name: AppSwitch, on: boolean) => void;
}

export function LetComputersInRow({ view, offReason, onSwitch }: LetComputersInProps) {
  return (
    <SettingsRow
      title={letComputersInCopy.title}
      sentence={letComputersInCopy.sentence}
      control={
        <SwitchControl
          label={letComputersInCopy.title}
          on={view.letComputersIn}
          disabled={offReason !== null && !view.letComputersIn}
          onChange={(on) => onSwitch("letComputersIn", on)}
        />
      }
    >
      <div className="settings-status detail">{letComputersInNoteFor(view.letComputersIn, offReason)}</div>
    </SettingsRow>
  );
}

interface ComputerRowProps {
  computer: ComputerView;
  offReason: string | null;
  actions: ComputerActions;
}

export function ComputerRow({ computer, offReason, actions }: ComputerRowProps) {
  const { copy } = computer;
  return copy.kind === "takenOver" ? (
    <TakenOverRow computer={computer} copy={copy} actions={actions} />
  ) : (
    <OtherComputerRow computer={computer} copy={copy} offReason={offReason} actions={actions} />
  );
}

interface OtherComputerRowProps extends ComputerRowProps {
  copy: PlainCopy;
}

function OtherComputerRow({ computer, copy, offReason, actions }: OtherComputerRowProps) {
  const [removing, setRemoving] = useState(false);
  const { busy, error, setError, run } = useBusyAction();
  const { address, connection, name } = computer;
  const chip = computerChip(computer);
  const missing = connection.kind === "connected" ? missingText(connection.about) : null;
  const keep = () => {
    setError(null);
    setRemoving(false);
  };
  return (
    <SettingsRow
      below={!removing && <LiveCopy computer={computer} copy={copy} offReason={offReason} actions={actions} />}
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
          ? removeComputerText(computer)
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
      {!removing && connection.kind === "connected" && <SignInsThere computerId={computer.id} name={name} />}
      {!removing && connection.kind === "notConnected" && connection.problem.command && (
        <CommandToRun command={connection.problem.command} />
      )}
      {!removing && connection.kind !== "connected" && (
        <UpdateThere
          address={address}
          name={name}
          problem={connection.kind === "notConnected" ? connection.problem : null}
        />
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
            <UpdateThere address={address.trim()} name={address.trim()} problem={notAdded.problem} isNew />
            {notAdded.publicHost && <div className="agent-warning">{publicHostText(notAdded.publicHost)}</div>}
          </div>
        )}
      </form>
    </SettingsRow>
  );
}

export function ComputersSection({ actions, ...letIn }: LetComputersInProps & { actions: ComputerActions }) {
  const { list, error } = actions;
  return (
    <>
      {letIn.offReason !== null && <RemoteAccessOff reason={letIn.offReason} />}
      <LetComputersInRow {...letIn} />
      <CopiesOfThisComputer />
      <p className="settings-intro">{computersIntro}</p>
      {error && <div className="settings-error">{error}</div>}
      {list?.length === 0 && <div className="settings-row quiet-row">No other computers added yet</div>}
      {list?.map((computer) => (
        <ComputerRow key={computer.id} computer={computer} offReason={letIn.offReason} actions={actions} />
      ))}
      {letIn.offReason === null && <AddComputerRow actions={actions} />}
    </>
  );
}
