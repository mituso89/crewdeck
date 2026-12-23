import { type FormEvent, useState } from "react";

import type { Direction, Project } from "@contract";

import { SettingsRow, SettingsSelect } from "./SettingsControls";
import { errorText } from "./ipc";
import { addDirectionCopy, directionScope, directionsIntro } from "./settingsState";
import type { DirectionActions } from "./useDirections";

function ScopeSelect({
  projects,
  projectId,
  label,
  onChange,
}: {
  projects: Project[];
  projectId: string | null;
  label: string;
  onChange: (projectId: string | null) => void;
}) {
  return (
    <SettingsSelect value={projectId ?? ""} ariaLabel={label} onChange={(value) => onChange(value || null)}>
      <option value="">All projects</option>
      {projects.map((project) => (
        <option key={project.id} value={project.id}>
          {project.name}
        </option>
      ))}
    </SettingsSelect>
  );
}

function useBusyAction() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (work: () => Promise<void>, done: () => void) => {
    setBusy(true);
    setError(null);
    work()
      .then(done)
      .catch((cause: unknown) => setError(errorText(cause)))
      .finally(() => setBusy(false));
  };
  return { busy, error, setError, run };
}

function DirectionForm({
  projects,
  direction,
  save,
  onDone,
  onCancel,
}: {
  projects: Project[];
  direction: Direction | null;
  save: (projectId: string | null, text: string) => Promise<void>;
  onDone: () => void;
  onCancel?: () => void;
}) {
  const [text, setText] = useState(direction?.text ?? "");
  const [projectId, setProjectId] = useState<string | null>(direction?.projectId ?? null);
  const { busy, error, run } = useBusyAction();
  const chosen = projects.some((project) => project.id === projectId) ? projectId : null;
  const name = direction ? "Edit direction" : "New direction";
  const submit = (event: FormEvent) => {
    event.preventDefault();
    run(
      () => save(chosen, text),
      () => {
        setText("");
        onDone();
      },
    );
  };
  return (
    <form className="direction-form" aria-label={name} onSubmit={submit}>
      <textarea
        className="settings-input direction-text"
        rows={2}
        value={text}
        placeholder="For example: write the tests first"
        aria-label={`${name} text`}
        onChange={(event) => setText(event.target.value)}
      />
      <div className="direction-form-actions">
        <span className="control-label">Applies to</span>
        <ScopeSelect projects={projects} projectId={chosen} label={`${name} scope`} onChange={setProjectId} />
        {onCancel && (
          <button type="button" className="btn ghost" disabled={busy} onClick={onCancel}>
            Cancel
          </button>
        )}
        <button type="submit" className="btn primary" disabled={busy || !text.trim()}>
          {direction ? "Save" : "Add"}
        </button>
      </div>
      {error && <div className="settings-error">{error}</div>}
    </form>
  );
}

export function DirectionRow({
  direction,
  projects,
  actions,
}: {
  direction: Direction;
  projects: Project[];
  actions: DirectionActions;
}) {
  const [mode, setMode] = useState<"show" | "edit" | "delete">("show");
  const { busy, error, setError, run } = useBusyAction();
  const show = () => {
    setError(null);
    setMode("show");
  };
  if (mode === "edit") {
    return (
      <section className="settings-row direction-edit">
        <DirectionForm
          projects={projects}
          direction={direction}
          save={(projectId, text) => actions.update(direction.id, projectId, text)}
          onDone={show}
          onCancel={show}
        />
      </section>
    );
  }
  return (
    <SettingsRow
      title={<span className="direction-title">{direction.text}</span>}
      sentence={directionScope(direction, projects)}
      error={error}
      control={
        mode === "delete" ? (
          <>
            <button type="button" className="btn ghost" disabled={busy} onClick={show}>
              Keep
            </button>
            <button
              type="button"
              className="btn danger"
              disabled={busy}
              onClick={() => run(() => actions.remove(direction.id), show)}
            >
              Delete
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn ghost"
              aria-label={`Edit ${direction.text}`}
              onClick={() => setMode("edit")}
            >
              Edit
            </button>
            <button
              type="button"
              className="btn ghost"
              aria-label={`Delete ${direction.text}`}
              onClick={() => setMode("delete")}
            >
              Delete
            </button>
          </>
        )
      }
    />
  );
}

export function AddDirectionRow({ projects, actions }: { projects: Project[]; actions: DirectionActions }) {
  return (
    <SettingsRow title={addDirectionCopy.title} sentence={addDirectionCopy.sentence}>
      <DirectionForm projects={projects} direction={null} save={actions.add} onDone={() => {}} />
    </SettingsRow>
  );
}

export function DirectionsSection({ projects, actions }: { projects: Project[]; actions: DirectionActions }) {
  const { list, error } = actions;
  return (
    <>
      <p className="settings-intro">{directionsIntro}</p>
      {error && <div className="settings-error">{error}</div>}
      {list?.length === 0 && <div className="settings-row quiet-row">No directions yet</div>}
      {list?.map((direction) => (
        <DirectionRow key={direction.id} direction={direction} projects={projects} actions={actions} />
      ))}
      <AddDirectionRow projects={projects} actions={actions} />
    </>
  );
}
