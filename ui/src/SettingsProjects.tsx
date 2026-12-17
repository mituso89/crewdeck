import type { Project } from "@contract";

import { SettingsRow } from "./SettingsControls";
import { addProjectCopy, projectCopy, type ProjectRemoveState } from "./settingsState";

export function ProjectRow({
  project,
  removeState,
  onConfirm,
  onCancel,
  onRemove,
}: {
  project: Project;
  removeState: ProjectRemoveState;
  onConfirm: (project: Project) => void;
  onCancel: () => void;
  onRemove: (project: Project) => void;
}) {
  if (removeState.confirmingId === project.id) {
    return (
      <SettingsRow
        key={project.id}
        title={`Remove ${project.name} from crewdeck?`}
        sentence="The folder and its files stay on disk."
        error={removeState.error}
        control={
          <>
            <button type="button" className="btn ghost" onClick={onCancel}>
              Keep
            </button>
            <button type="button" className="btn danger" onClick={() => onRemove(project)}>
              Remove
            </button>
          </>
        }
      />
    );
  }
  const copy = projectCopy(project);
  return (
    <SettingsRow
      key={project.id}
      title={copy.title}
      sentence={copy.sentence}
      monoSentence
      control={
        <button type="button" className="btn ghost" onClick={() => onConfirm(project)}>
          Remove
        </button>
      }
    />
  );
}

export function AddProjectRow({
  path,
  error,
  onPathChange,
  onAdd,
  onChoose,
}: {
  path: string;
  error: string | null;
  onPathChange: (path: string) => void;
  onAdd: (path: string) => void;
  onChoose: () => void;
}) {
  return (
    <SettingsRow
      key="add-project"
      title={addProjectCopy.title}
      sentence={addProjectCopy.sentence}
      error={error}
      control={
        <>
          <input
            className="settings-input mono project-path"
            value={path}
            placeholder="/path/to/repo"
            aria-label="Project path"
            onChange={(event) => onPathChange(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") {
                onAdd(path);
              }
            }}
          />
          <button type="button" className="btn secondary" onClick={onChoose}>
            Choose folder
          </button>
          <button type="button" className="btn primary" onClick={() => onAdd(path)}>
            Add
          </button>
        </>
      }
    />
  );
}

export interface ProjectsSectionProps {
  projects: Project[];
  removeState: ProjectRemoveState;
  newProjectPath: string;
  addProjectError: string | null;
  onConfirmRemove: (project: Project) => void;
  onCancelRemove: () => void;
  onRemoveProject: (project: Project) => void;
  onProjectPathChange: (path: string) => void;
  onAddProject: (path: string) => void;
  onChooseFolder: () => void;
}

export function ProjectsSection({
  projects,
  removeState,
  newProjectPath,
  addProjectError,
  onConfirmRemove,
  onCancelRemove,
  onRemoveProject,
  onProjectPathChange,
  onAddProject,
  onChooseFolder,
}: ProjectsSectionProps) {
  const rowProps = {
    removeState,
    onConfirm: onConfirmRemove,
    onCancel: onCancelRemove,
    onRemove: onRemoveProject,
  };
  return (
    <>
      <p className="settings-intro">Projects are local git folders. Removing one never deletes files.</p>
      {projects.length ? projects.map((project) => (
        <ProjectRow key={project.id} project={project} {...rowProps} />
      )) : (
        <div className="settings-row quiet-row">No projects yet</div>
      )}
      <AddProjectRow
        path={newProjectPath}
        error={addProjectError}
        onPathChange={onProjectPathChange}
        onAdd={onAddProject}
        onChoose={onChooseFolder}
      />
    </>
  );
}
