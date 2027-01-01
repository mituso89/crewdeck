import { type FormEvent, useCallback, useContext, useEffect, useRef, useState } from "react";

import type { ComputerSignIns, LeavingProject, OtherComputer, Project, ProjectSource, SignInThere } from "@contract";

import { codeHostSentence } from "./codeHosts";
import { useCore } from "./core";
import { changeComputer, chooseProjectFolder, computerSignIns, errorText } from "./ipc";
import { OthersContext, type PlacedProject } from "./others";
import {
  computerName,
  goesAlong,
  laterProblemText,
  onItsOwnScreenText,
  openTasksText,
  placeInText,
  signInChip,
  staysBehind,
  thisComputer,
} from "./runsOn";
import { CommandToRun, SettingsRow, SettingsSelect } from "./SettingsControls";
import { addProjectCopy } from "./settingsState";
import { useBusyAction } from "./useBusyAction";

const HERE = "";

export type PlaceProjectAt = (computerId: string | null, source: ProjectSource) => Promise<void>;

interface PlaceFormProps {
  label: string;
  computers: OtherComputer[];
  places: (string | null)[];
  start: string | null;
  submit: string;
  submitting: string;
  doing: (place: string) => string;
  sendsChosenFolder?: boolean;
  onSubmit: PlaceProjectAt;
  onSubmitted?: () => void;
  onFailedLater: (text: string) => void;
  onCancel?: () => void;
}

export function PlaceForm({
  label,
  computers,
  places,
  start,
  submit,
  submitting,
  doing,
  sendsChosenFolder = false,
  onSubmit,
  onSubmitted,
  onFailedLater,
  onCancel,
}: PlaceFormProps) {
  const [computerId, setComputerId] = useState(start);
  const [kind, setKind] = useState<ProjectSource["kind"]>("folder");
  const [path, setPath] = useState("");
  const [address, setAddress] = useState("");
  const [folder, setFolder] = useState("");
  const { busy, error, setError, run } = useBusyAction();
  const source: ProjectSource =
    kind === "folder"
      ? { kind, path: path.trim() }
      : { kind, address: address.trim(), folder: folder.trim() || null };
  const ready = !busy && (source.kind === "folder" ? source.path : source.address) !== "";
  const isShown = useRef(false);
  useEffect(() => {
    isShown.current = true;
    return () => {
      isShown.current = false;
    };
  }, []);
  const send = (chosen: ProjectSource) =>
    run(
      () =>
        onSubmit(computerId, chosen).catch((cause: unknown) => {
          if (!isShown.current) {
            onFailedLater(laterProblemText(doing(placeInText(computers, computerId)), errorText(cause)));
          }
          throw cause;
        }),
      () => {
        if (isShown.current) {
          setPath("");
          setAddress("");
          setFolder("");
          onSubmitted?.();
        }
      },
    );
  const choose = () => {
    chooseProjectFolder()
      .then((chosen) => {
        if (chosen) {
          setPath(chosen);
          if (sendsChosenFolder) {
            send({ kind: "folder", path: chosen });
          }
        }
      })
      .catch((cause: unknown) => setError(errorText(cause)));
  };
  return (
    <form
      className="service-key-form"
      aria-label={label}
      onSubmit={(event: FormEvent) => {
        event.preventDefault();
        if (ready) {
          send(source);
        }
      }}
    >
      <div className="service-key-fields">
        {(onCancel || places.length > 1) && (
          <>
            <span className="control-label">{onCancel ? "New computer" : "Runs on"}</span>
            <SettingsSelect
              value={computerId ?? HERE}
              ariaLabel={onCancel ? "New computer" : "Runs on"}
              disabled={busy}
              onChange={(value) => setComputerId(value === HERE ? null : value)}
            >
              {places.map((id) => {
                const away = computers.some((computer) => computer.id === id && !computer.reachable);
                return (
                  <option key={id ?? HERE} value={id ?? HERE} disabled={away}>
                    {computerName(computers, id)}
                    {away ? " (out of reach)" : ""}
                  </option>
                );
              })}
            </SettingsSelect>
          </>
        )}
        <SettingsSelect
          value={kind}
          ariaLabel="Where the files come from"
          disabled={busy}
          onChange={(value) => setKind(value as ProjectSource["kind"])}
        >
          <option value="folder">Existing folder</option>
          <option value="clone">Clone a repository</option>
        </SettingsSelect>
        {kind === "folder" ? (
          <input
            className="settings-input mono project-path"
            value={path}
            placeholder="/path/to/repo"
            aria-label="Project path"
            disabled={busy}
            onChange={(event) => setPath(event.target.value)}
          />
        ) : (
          <>
            <input
              className="settings-input mono"
              value={address}
              placeholder="git@github.com:acme/app.git"
              aria-label="Repository address"
              disabled={busy}
              onChange={(event) => setAddress(event.target.value)}
            />
            <input
              className="settings-input mono"
              value={folder}
              placeholder="New folder (optional)"
              aria-label="New folder for the clone"
              disabled={busy}
              onChange={(event) => setFolder(event.target.value)}
            />
          </>
        )}
        {kind === "folder" && computerId === null && (
          <button type="button" className="btn secondary" disabled={busy} onClick={choose}>
            Choose folder
          </button>
        )}
        <span className="place-actions">
          {onCancel && (
            <button type="button" className="btn ghost" disabled={busy} onClick={onCancel}>
              Keep
            </button>
          )}
          <button type="submit" className="btn primary" disabled={!ready}>
            {busy ? submitting : submit}
          </button>
        </span>
      </div>
      {busy && kind === "clone" && (
        <div className="settings-status detail">
          Cloning on {placeInText(computers, computerId)}. A large repository takes a while.
        </div>
      )}
      {error && <div className="settings-error">{error}</div>}
    </form>
  );
}

export interface PlacingResult {
  text: string;
}

export function PlacingNotice({ result }: { result: PlacingResult }) {
  const line = useRef<HTMLDivElement>(null);
  useEffect(() => {
    line.current?.scrollIntoView?.({ block: "nearest" });
  }, [result]);
  return (
    <div ref={line} className="settings-status placing-notice" role="status">
      {result.text}
    </div>
  );
}

export interface AddProjectProps {
  computer: OtherComputer | null;
  onAdd: PlaceProjectAt;
  onAdded?: () => void;
  onFailedLater: (text: string) => void;
}

export function AddProjectRow({ computer, onAdd, onAdded, onFailedLater }: AddProjectProps) {
  const computers = useContext(OthersContext).list;
  return (
    <SettingsRow {...addProjectCopy}>
      <PlaceForm
        label="New project"
        computers={computers}
        places={[null, ...computers.map(({ id }) => id)]}
        start={computer?.id ?? null}
        submit="Add"
        submitting="Adding..."
        doing={(place) => `adding a project on ${place}`}
        sendsChosenFolder
        onSubmit={onAdd}
        onSubmitted={onAdded}
        onFailedLater={onFailedLater}
      />
    </SettingsRow>
  );
}

export interface RunsOnProps {
  computer: OtherComputer | null;
  onChanged: (placed: PlacedProject) => void;
  onFailedLater: (text: string) => void;
}

function ChangeComputerForm({
  project,
  computer,
  computers,
  onDone,
  onFailedLater,
  onCancel,
}: {
  project: Project;
  computer: OtherComputer | null;
  computers: OtherComputer[];
  onDone: (placed: PlacedProject) => void;
  onFailedLater: (text: string) => void;
  onCancel: () => void;
}) {
  const { leavingProject } = useCore();
  const [leaving, setLeaving] = useState<LeavingProject | null>(null);
  const [error, setError] = useState<string | null>(null);
  const from = computer?.id ?? null;
  useEffect(() => {
    let left = false;
    leavingProject(project.id)
      .then((found) => !left && setLeaving(found))
      .catch((cause: unknown) => !left && setError(errorText(cause)));
    return () => {
      left = true;
    };
  }, [leavingProject, project.id]);
  const places = [null, ...computers.map(({ id }) => id)].filter((id) => id !== from);
  const start = places.find((id) => id === null || computers.some((other) => other.id === id && other.reachable));
  const keep = (
    <button type="button" className="btn ghost" onClick={onCancel}>
      Keep
    </button>
  );
  if (error !== null || leaving === null || leaving.openTasks > 0) {
    return (
      <div className="service-key-form">
        {error !== null ? (
          <div className="settings-error">{error}</div>
        ) : (
          <div className="settings-status detail">
            {leaving === null ? "Looking at the project..." : openTasksText(leaving.openTasks)}
          </div>
        )}
        {keep}
      </div>
    );
  }
  const change: PlaceProjectAt = async (to, source) => {
    const changed = await changeComputer({ projectId: project.id, from, to, source });
    const before = placeInText(computers, from);
    const now = placeInText(computers, to);
    const notice =
      changed.kind === "changed"
        ? `${project.name} now runs on ${now}.`
        : `${project.name} was added on ${now}, but it could not be removed from ${before}: ${
            changed.reason
          } Then remove it from ${before}, so that it does not run in two places.`;
    onDone({ project: changed.project, computerId: to, notice, movedId: project.id });
  };
  return (
    <>
      <div className="project-review-help">{goesAlong}</div>
      <div className="project-review-help">{staysBehind(leaving, placeInText(computers, from))}</div>
      <PlaceForm
        label={`Change the computer of ${project.name}`}
        computers={computers}
        places={places}
        start={start ?? places[0]}
        submit="Change computer"
        submitting="Changing..."
        doing={(place) => `changing the computer of ${project.name} to ${place}`}
        onSubmit={change}
        onFailedLater={onFailedLater}
        onCancel={onCancel}
      />
    </>
  );
}

export function ProjectRunsOn({ project, computer, onChanged, onFailedLater }: RunsOnProps & { project: Project }) {
  const computers = useContext(OthersContext).list;
  const [changing, setChanging] = useState(false);
  if (computers.length === 0) {
    return null;
  }
  return (
    <>
      <div className="project-review">
        <div className="project-review-field">
          <span className="control-label">Runs on</span>
          <span className="runs-on-name">{computer?.name ?? thisComputer}</span>
          {!changing && (
            <button
              type="button"
              className="btn ghost small"
              aria-label={`Change the computer of ${project.name}`}
              onClick={() => setChanging(true)}
            >
              Change computer
            </button>
          )}
        </div>
      </div>
      {changing && (
        <ChangeComputerForm
          project={project}
          computer={computer}
          computers={computers}
          onDone={(placed) => {
            setChanging(false);
            onChanged(placed);
          }}
          onFailedLater={onFailedLater}
          onCancel={() => setChanging(false)}
        />
      )}
    </>
  );
}

function SignInRow({ signIn, computer }: { signIn: SignInThere; computer: string }) {
  const chip = signInChip(signIn.status);
  return (
    <li className="sign-in-there">
      <span className="agent-heading">
        {signIn.name}
        <span className={`status-chip ${chip.tone}`}>
          <span className="status-dot" />
          {chip.label}
        </span>
      </span>
      {signIn.detail && <div className="settings-status detail">{signIn.detail}</div>}
      {signIn.command && (
        <CommandToRun
          intro={signIn.onItsOwnScreen ? onItsOwnScreenText(computer) : undefined}
          command={signIn.command}
        />
      )}
    </li>
  );
}

export function SignInsThere({ computerId, name }: { computerId: string; name: string }) {
  const [found, setFound] = useState<ComputerSignIns | null>(null);
  const { busy, error, run } = useBusyAction();
  const check = useCallback(async () => setFound(await computerSignIns(computerId)), [computerId]);
  return (
    <div className="sign-ins-there">
      {found && (
        <ul aria-label={`Sign-ins on ${name}`}>
          {found.signIns.map((signIn) => (
            <SignInRow key={signIn.name} signIn={signIn} computer={name} />
          ))}
          {found.codeHosts.map((host) => (
            <li key={host.id} className="sign-in-there">
              {host.address}
              <div className="settings-status detail">{codeHostSentence(host)}</div>
            </li>
          ))}
        </ul>
      )}
      {error && <div className="settings-error">{error}</div>}
      <button
        type="button"
        className="btn ghost small"
        aria-label={`Check the sign-ins on ${name}`}
        disabled={busy}
        onClick={() => run(check, () => undefined)}
      >
        {busy ? "Checking sign-ins..." : found ? "Check sign-ins again" : "Show sign-ins"}
      </button>
    </div>
  );
}
