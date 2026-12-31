import { useEffect, useState } from "react";

import type { Project, SecondTarget } from "@contract";

import { SwitchControl } from "./SettingsControls";

export interface SecondTargetProps {
  targets: SecondTarget[];
  onSave: (project: Project, target: Omit<SecondTarget, "projectId">) => Promise<boolean>;
  onRemove: (project: Project) => Promise<boolean>;
}

interface Draft {
  branch: string;
  firstDraft: boolean;
  firstLabel: string;
  firstAssignee: string;
}

function draftOf(saved: SecondTarget | null): Draft {
  return {
    branch: saved?.branch ?? "",
    firstDraft: saved?.firstDraft ?? true,
    firstLabel: saved?.firstLabel ?? "",
    firstAssignee: saved?.firstAssignee ?? "",
  };
}

function isSame(left: Draft, right: Draft): boolean {
  return (
    left.branch.trim() === right.branch &&
    left.firstDraft === right.firstDraft &&
    left.firstLabel.trim() === right.firstLabel &&
    left.firstAssignee.trim() === right.firstAssignee
  );
}

export function ProjectSecondTarget({
  project,
  error,
  targets,
  onSave,
  onRemove,
}: SecondTargetProps & { project: Project; error: string | null }) {
  const saved = targets.find((target) => target.projectId === project.id) ?? null;
  const [draft, setDraft] = useState(() => draftOf(saved));
  const [busy, setBusy] = useState(false);
  const savedKey = JSON.stringify(saved);
  useEffect(() => setDraft(draftOf(JSON.parse(savedKey) as SecondTarget | null)), [savedKey]);
  const ready = !busy && draft.branch.trim() !== "" && !isSame(draft, draftOf(saved));
  const run = (work: Promise<boolean>) => {
    setBusy(true);
    void work.finally(() => setBusy(false));
  };
  const save = () => {
    if (ready) {
      run(
        onSave(project, {
          branch: draft.branch.trim(),
          firstDraft: draft.firstDraft,
          firstLabel: draft.firstLabel.trim() || null,
          firstAssignee: draft.firstAssignee.trim() || null,
        }),
      );
    }
  };
  const field = (name: "branch" | "firstLabel" | "firstAssignee", label: string, placeholder: string) => (
    <input
      className="settings-input mono"
      value={draft[name]}
      placeholder={placeholder}
      spellCheck={false}
      autoCapitalize="off"
      autoCorrect="off"
      aria-label={label}
      onChange={(event) => setDraft({ ...draft, [name]: event.target.value })}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          save();
        }
      }}
    />
  );
  return (
    <div className="second-target">
      <span className="control-label">Also open a pull request to</span>
      <div className="project-review-help">
        For a branch where a tester tries the work first. A task then opens two pull requests: the first to its own
        target, and one to this branch. You merge the one to this branch, the tester tries it, and after you press
        Tester confirmed crewdeck offers to merge the first one. crewdeck asks before each merge.
      </div>
      <div className="remembered-add">
        {field("branch", `${project.name} second target branch`, "Such as test/integration")}
        {saved && (
          <button
            type="button"
            className="btn ghost small"
            disabled={busy}
            aria-label={`Turn off the second target of ${project.name}`}
            onClick={() => run(onRemove(project))}
          >
            Turn off
          </button>
        )}
        <button
          type="button"
          className="btn secondary small"
          disabled={!ready}
          aria-label={`Save the second target of ${project.name}`}
          onClick={save}
        >
          Save
        </button>
      </div>
      {error && <div className="settings-error">{error}</div>}
      {(saved || draft.branch.trim() !== "") && (
        <>
          <div className="second-target-first">
            <span className="second-target-heading">First pull request</span>
            <span className="second-target-field">
              Draft
              <SwitchControl
                label={`${project.name} opens the first pull request as a draft`}
                on={draft.firstDraft}
                onChange={(firstDraft) => setDraft({ ...draft, firstDraft })}
              />
            </span>
            <span className="second-target-field">
              Label
              {field("firstLabel", `Label of the first pull request of ${project.name}`, "None")}
            </span>
            <span className="second-target-field">
              Assignee
              {field("firstAssignee", `Assignee of the first pull request of ${project.name}`, "Nobody")}
            </span>
          </div>
          <div className="project-review-help">
            The label must exist on GitHub. On GitHub, @me is the account that is signed in. Azure DevOps has no
            assignee, so it is left out there.
          </div>
        </>
      )}
    </div>
  );
}
