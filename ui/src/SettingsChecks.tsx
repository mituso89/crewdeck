import { useEffect, useState } from "react";

import type { Project, ProjectCheck } from "@contract";

const CHECKS_PER_PROJECT = 5;
const DEFAULT_MINUTES = 30;
const MOST_MINUTES = 24 * 60;

export interface ProjectChecksProps {
  checks: ProjectCheck[];
  onAdd: (project: Project, command: string, minutes: number) => Promise<boolean>;
  onMinutesChange: (project: Project, check: ProjectCheck, minutes: number) => Promise<boolean>;
  onDelete: (project: Project, check: ProjectCheck) => void;
  onClean: (project: Project) => Promise<string | null>;
}

function readMinutes(text: string): number | null {
  const minutes = Number(text);
  return Number.isInteger(minutes) && minutes >= 1 && minutes <= MOST_MINUTES ? minutes : null;
}

function MinutesInput({
  label,
  value,
  onChange,
  onEnter,
  onLeave,
}: {
  label: string;
  value: string;
  onChange: (value: string) => void;
  onEnter: () => void;
  onLeave?: () => void;
}) {
  return (
    <span className="check-minutes">
      up to
      <input
        className="settings-input mono"
        type="number"
        min={1}
        max={MOST_MINUTES}
        value={value}
        aria-label={label}
        aria-invalid={readMinutes(value) === null}
        onChange={(event) => onChange(event.target.value)}
        onBlur={onLeave}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            onEnter();
          }
        }}
      />
      min
    </span>
  );
}

function CheckRow({
  project,
  check,
  onMinutesChange,
  onDelete,
}: Pick<ProjectChecksProps, "onMinutesChange" | "onDelete"> & { project: Project; check: ProjectCheck }) {
  const [draft, setDraft] = useState(String(check.minutes));
  useEffect(() => setDraft(String(check.minutes)), [check.minutes]);
  const save = () => {
    const minutes = readMinutes(draft);
    if (minutes === null) {
      setDraft(String(check.minutes));
    } else if (minutes !== check.minutes) {
      void onMinutesChange(project, check, minutes).then((saved) => {
        if (!saved) {
          setDraft(String(check.minutes));
        }
      });
    }
  };
  return (
    <li>
      <code className="command-pill">{check.command}</code>
      <MinutesInput
        label={`Time limit of ${check.command} in ${project.name}, in minutes`}
        value={draft}
        onChange={setDraft}
        onEnter={save}
        onLeave={save}
      />
      <button
        type="button"
        className="btn ghost small"
        aria-label={`Delete required check ${check.command} from ${project.name}`}
        onClick={() => onDelete(project, check)}
      >
        Delete
      </button>
    </li>
  );
}

export function ProjectChecks({
  project,
  checks,
  onAdd,
  onMinutesChange,
  onDelete,
  onClean,
}: ProjectChecksProps & { project: Project }) {
  const [draft, setDraft] = useState("");
  const [minutes, setMinutes] = useState(String(DEFAULT_MINUTES));
  const [cleaning, setCleaning] = useState(false);
  const [cleaned, setCleaned] = useState<string | null>(null);
  const own = checks.filter((check) => check.projectId === project.id);
  const limit = readMinutes(minutes);
  const ready = draft.trim() !== "" && limit !== null;
  const add = () => {
    if (!ready) {
      return;
    }
    void onAdd(project, draft, limit).then((saved) => {
      if (saved) {
        setDraft("");
        setMinutes(String(DEFAULT_MINUTES));
      }
    });
  };
  const clean = () => {
    setCleaning(true);
    setCleaned(null);
    void onClean(project)
      .then(setCleaned)
      .finally(() => setCleaning(false));
  };
  return (
    <div className="project-checks">
      <span className="control-label">Required checks</span>
      <div className="project-review-help">
        crewdeck runs these commands itself on finished work, before the review. Work cannot land or be pushed until all
        of them pass. Each is one program with its arguments; for more, name a script. They run on this computer without
        asking, on code that crewmates wrote, so they are as powerful as that code.
      </div>
      {own.length > 0 && (
        <ul className="remembered-list" aria-label={`${project.name} required checks`}>
          {own.map((check) => (
            <CheckRow
              key={check.id}
              project={project}
              check={check}
              onMinutesChange={onMinutesChange}
              onDelete={onDelete}
            />
          ))}
        </ul>
      )}
      {own.length < CHECKS_PER_PROJECT ? (
        <div className="remembered-add">
          <input
            className="settings-input mono"
            value={draft}
            placeholder="Such as npm test"
            spellCheck={false}
            autoCapitalize="off"
            autoCorrect="off"
            aria-label={`${project.name} required check to add`}
            onChange={(event) => setDraft(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                add();
              }
            }}
          />
          <MinutesInput
            label={`Time limit of the new required check for ${project.name}, in minutes`}
            value={minutes}
            onChange={setMinutes}
            onEnter={add}
          />
          <button
            type="button"
            className="btn secondary small"
            disabled={!ready}
            aria-label={`Add this required check to ${project.name}`}
            onClick={add}
          >
            Add
          </button>
        </div>
      ) : (
        <div className="project-review-help">
          This is the most a project can have. For more, put the steps in one script and name that script.
        </div>
      )}
      {own.length > 0 && (
        <div className="check-folder">
          <button
            type="button"
            className="btn secondary small"
            disabled={cleaning}
            aria-label={`Clean the check folder of ${project.name}`}
            onClick={clean}
          >
            {cleaning ? "Cleaning..." : "Clean check folder"}
          </button>
          <span className="project-review-help" role="status">
            {cleaned ??
              "Checks run in a folder of their own that keeps ignored files, like node_modules, between runs. Clean it when a check behaves oddly."}
          </span>
        </div>
      )}
    </div>
  );
}
