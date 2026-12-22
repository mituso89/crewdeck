import type { AgentKind, AgentModel, AgentStatusView, CareLevel, FinishMode, Project } from "@contract";

import { SettingsRow, SettingsSelect } from "./SettingsControls";
import {
  addProjectCopy,
  agentCopy,
  careChoices,
  cloudWorkerNote,
  finishChoices,
  finishHelp,
  projectCopy,
  reviewerModelChoices,
  reviewHelp,
  type ProjectRemoveState,
  type ProjectSettingError,
} from "./settingsState";

export interface ProjectReviewProps {
  crewModels: AgentModel[];
  devin: AgentStatusView | null;
  checking: boolean;
  settingError: ProjectSettingError | null;
  onCareChange: (project: Project, care: CareLevel) => void;
  onReviewerModelChange: (project: Project, model: string | null) => void;
  onFinishModeChange: (project: Project, mode: FinishMode) => void;
}

function ProjectReview({
  project,
  crewModels,
  devin,
  checking,
  onCareChange,
  onReviewerModelChange,
}: Omit<ProjectReviewProps, "settingError" | "onFinishModeChange"> & { project: Project }) {
  const saved = project.reviewerModel ?? null;
  const crewModel = crewModels.find((crew) => crew.agent === project.crewAgent)?.model ?? null;
  const choices = reviewerModelChoices(saved, devin?.models ?? [], crewModel, !checking && devin !== null);
  return (
    <>
      <div className="project-review">
        <div className="project-review-field">
          <span className="control-label">Care</span>
          <SettingsSelect
            value={project.care}
            ariaLabel={`${project.name} care`}
            onChange={(value) => onCareChange(project, value as CareLevel)}
          >
            {careChoices.map((choice) => (
              <option key={choice.value} value={choice.value}>
                {choice.label}
              </option>
            ))}
          </SettingsSelect>
        </div>
        <div className="project-review-field">
          <span className="control-label">Reviewer model</span>
          <SettingsSelect
            value={saved ?? ""}
            disabled={checking || choices.length === 1}
            className="model-select"
            ariaLabel={`${project.name} reviewer model`}
            onChange={(value) => onReviewerModelChange(project, value || null)}
          >
            {choices.map((choice) => (
              <option key={choice.value ?? "automatic"} value={choice.value ?? ""} title={choice.description ?? undefined}>
                {choice.label}
              </option>
            ))}
          </SettingsSelect>
        </div>
      </div>
      <div className="project-review-help">{reviewHelp(project, devin, crewModel, checking)}</div>
    </>
  );
}

function ProjectFinish({
  project,
  onFinishModeChange,
}: Pick<ProjectReviewProps, "onFinishModeChange"> & { project: Project }) {
  return (
    <>
      <div className="project-review">
        <div className="project-review-field">
          <span className="control-label">Finish</span>
          <SettingsSelect
            value={project.finishMode}
            ariaLabel={`${project.name} finish mode`}
            onChange={(value) => onFinishModeChange(project, value as FinishMode)}
          >
            {finishChoices.map((choice) => (
              <option key={choice.value} value={choice.value}>
                {choice.label}
              </option>
            ))}
          </SettingsSelect>
        </div>
      </div>
      <div className="project-review-help">{finishHelp(project.finishMode)}</div>
    </>
  );
}

export function ProjectRow({
  project,
  removeState,
  agentStatus,
  onAgentChange,
  onConfirm,
  onCancel,
  onRemove,
  review,
  onWorkerLocationChange,
}: {
  project: Project;
  removeState: ProjectRemoveState;
  agentStatus: AgentStatusView | null;
  onAgentChange: (project: Project, agent: AgentKind) => void;
  onConfirm: (project: Project) => void;
  onCancel: () => void;
  onRemove: (project: Project) => void;
  review: ProjectReviewProps;
  onWorkerLocationChange: (project: Project, location: string) => void;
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
  const { settingError, onFinishModeChange, ...reviewProps } = review;
  const agentSentence = agentCopy(project.crewAgent, agentStatus, review.checking).sentence;
  return (
    <SettingsRow
      key={project.id}
      title={copy.title}
      sentence={copy.sentence}
      monoSentence
      error={settingError?.projectId === project.id ? settingError.message : null}
      control={
        <>
          <span className="control-label">Crew agent</span>
          <SettingsSelect
            value={project.crewAgent}
            ariaLabel={`${project.name} crew agent`}
            onChange={(value) => onAgentChange(project, value as AgentKind)}
          >
            <option value="devin">Devin</option>
            <option value="claude">Claude</option>
            <option value="codex">Codex</option>
          </SettingsSelect>
          {project.crewAgent === "devin" && (
            <SettingsSelect
              ariaLabel={`${project.name} worker location`}
              value={project.workerLocation}
              onChange={(value) => onWorkerLocationChange(project, value)}
            >
              <option value="local">Devin local</option>
              <option value="cloud">Devin cloud</option>
            </SettingsSelect>
          )}
          <button type="button" className="btn ghost" onClick={() => onConfirm(project)}>
            Remove
          </button>
        </>
      }
    >
      {project.workerLocation === "cloud" && <div className="settings-row-sentence">{cloudWorkerNote}</div>}
      <div className="project-agent-status">{agentSentence}</div>
      {(project.crewAgent === "claude" || project.crewAgent === "codex") && (
        <div className="agent-warning">
          {project.crewAgent === "codex" && (
            <>
              Shell commands run by Codex builders are not confined by crewdeck.<br />
            </>
          )}
          Claude and Codex work is reviewed by Devin, because their own settings can approve tools without asking crewdeck.
        </div>
      )}
      <ProjectReview project={project} {...reviewProps} />
      <ProjectFinish project={project} onFinishModeChange={onFinishModeChange} />
    </SettingsRow>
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
  review: ProjectReviewProps;
  newProjectPath: string;
  addProjectError: string | null;
  statuses: AgentStatusView[] | null;
  onProjectAgentChange: (project: Project, agent: AgentKind) => void;
  onConfirmRemove: (project: Project) => void;
  onCancelRemove: () => void;
  onRemoveProject: (project: Project) => void;
  onProjectPathChange: (path: string) => void;
  onAddProject: (path: string) => void;
  onChooseFolder: () => void;
  onWorkerLocationChange: (project: Project, location: string) => void;
}

export function ProjectsSection({
  projects,
  removeState,
  review,
  newProjectPath,
  addProjectError,
  statuses,
  onProjectAgentChange,
  onConfirmRemove,
  onCancelRemove,
  onRemoveProject,
  onProjectPathChange,
  onAddProject,
  onChooseFolder,
  onWorkerLocationChange,
}: ProjectsSectionProps) {
  const rowProps = {
    removeState,
    onAgentChange: onProjectAgentChange,
    onConfirm: onConfirmRemove,
    onCancel: onCancelRemove,
    onRemove: onRemoveProject,
    review,
    onWorkerLocationChange,
  };
  return (
    <>
      <p className="settings-intro">Projects are local git folders. Removing one never deletes files.</p>
      {projects.length ? projects.map((project) => (
        <ProjectRow
          key={project.id}
          project={project}
          agentStatus={statuses?.find((status) => status.agent === project.crewAgent) ?? null}
          {...rowProps}
        />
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
