import type { AgentKind, AgentModel, AgentStatusView, CareLevel, FinishMode, Project } from "@contract";

import { ProjectChecks, type ProjectChecksProps } from "./SettingsChecks";
import { ModelPicker, SettingsRow, SettingsSelect, SwitchControl } from "./SettingsControls";
import { ProjectRememberedCommands, type RememberedCommandsProps } from "./SettingsRememberedCommands";
import { ProjectSecondTarget, type SecondTargetProps } from "./SettingsSecondTarget";
import { SharedCardsList, type SharedCardsProps } from "./SettingsSharedCards";
import { ProjectTickets, type TicketsProps } from "./SettingsTickets";
import {
  addProjectCopy,
  agentCopy,
  builderModelChoices,
  careChoices,
  cloudWorkerNote,
  finishChoices,
  finishHelp,
  knownModelNames,
  modelChangeNote,
  projectCopy,
  reviewerModelChoices,
  reviewHelp,
  shareCardsHelp,
  type ProjectRemoveState,
  type ProjectSettingError,
} from "./settingsState";

export interface ProjectReviewProps {
  crewModels: AgentModel[];
  reviewer: AgentKind;
  reviewerStatus: AgentStatusView | null;
  checking: boolean;
  settingError: ProjectSettingError | null;
  onCareChange: (project: Project, care: CareLevel) => void;
  onReviewerModelChange: (project: Project, model: string | null) => void;
  onBuilderModelChange: (project: Project, model: string | null) => void;
  onFinishModeChange: (project: Project, mode: FinishMode) => void;
  onShareCardsChange: (project: Project, on: boolean) => void;
}

function ProjectReview({
  project,
  crewModels,
  reviewer,
  reviewerStatus,
  checking,
  onCareChange,
  onReviewerModelChange,
  onBuilderModelChange,
  builderStatus,
}: Omit<ProjectReviewProps, "settingError" | "onFinishModeChange" | "onShareCardsChange"> & { project: Project; builderStatus: AgentStatusView | null }) {
  const claudeBuilder = project.crewAgent === "claude";
  const builderModel = claudeBuilder ? (project.claudeBuilderModel ?? null) : null;
  const saved = project.reviewerModel ?? null;
  const crewModel = builderModel ?? crewModels.find((crew) => crew.agent === project.crewAgent)?.model ?? null;
  const builderNames = knownModelNames(crewModel, builderStatus?.models ?? []);
  const choices = reviewerModelChoices(
    saved,
    reviewerStatus?.models ?? [],
    builderNames,
    !checking && reviewerStatus !== null,
    reviewer,
  );
  return (
    <>
      <div className="project-review">
        {claudeBuilder && (
          <div className="project-review-field">
            <span className="control-label">Claude builder model</span>
            <ModelPicker
              value={builderModel}
              choices={builderModelChoices(
                builderModel,
                builderStatus?.models ?? [],
                !checking && builderStatus !== null,
              )}
              canType
              disabled={checking}
              ariaLabel={`${project.name} Claude builder model`}
              onChange={(model) => onBuilderModelChange(project, model)}
            />
          </div>
        )}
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
          <ModelPicker
            value={saved}
            choices={choices}
            canType={reviewer === "claude"}
            disabled={checking || (choices.length === 1 && reviewer !== "claude")}
            ariaLabel={`${project.name} reviewer model`}
            onChange={(model) => onReviewerModelChange(project, model)}
          />
        </div>
      </div>
      <div className="project-review-help">{reviewHelp(project, reviewer, reviewerStatus, builderNames, checking)}</div>
      {(claudeBuilder || project.care !== "quick") && <div className="project-review-help">{modelChangeNote}</div>}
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

function ProjectSharing({
  project,
  onShareCardsChange,
}: Pick<ProjectReviewProps, "onShareCardsChange"> & { project: Project }) {
  return (
    <>
      <div className="project-review">
        <div className="project-review-field">
          <span className="control-label">Share cards</span>
          <SwitchControl
            label={`${project.name} share cards`}
            on={project.shareCards}
            onChange={(on) => onShareCardsChange(project, on)}
          />
        </div>
      </div>
      <div className="project-review-help">{shareCardsHelp(project.shareCards)}</div>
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
  remembered,
  required,
  secondTarget,
  tickets,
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
  remembered?: RememberedCommandsProps;
  required?: ProjectChecksProps;
  secondTarget?: SecondTargetProps;
  tickets?: TicketsProps;
  onWorkerLocationChange: (project: Project, location: string) => void;
}) {
  if (removeState.confirmingId === project.id) {
    return (
      <SettingsRow
        key={project.id}
        title={`Remove ${project.name} from crewdeck?`}
        sentence="The folder and its files stay on disk. Its directions stop applying and come back if you add the project again."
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
  const { settingError, onFinishModeChange, onShareCardsChange, ...reviewProps } = review;
  const error = settingError?.projectId === project.id ? settingError : null;
  const secondTargetError = error?.setting === "secondTarget" ? error.message : null;
  const ticketsError = error?.setting === "tickets" ? error.message : null;
  const agentSentence = agentCopy(project.crewAgent, agentStatus, review.checking).sentence;
  return (
    <SettingsRow
      key={project.id}
      title={copy.title}
      sentence={copy.sentence}
      monoSentence
      error={secondTargetError || ticketsError ? null : error?.message}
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
      <ProjectReview project={project} builderStatus={agentStatus} {...reviewProps} />
      <ProjectFinish project={project} onFinishModeChange={onFinishModeChange} />
      {secondTarget && project.finishMode === "pullRequest" && (
        <ProjectSecondTarget project={project} error={secondTargetError} {...secondTarget} />
      )}
      {tickets && <ProjectTickets project={project} error={ticketsError} {...tickets} />}
      {required && <ProjectChecks project={project} {...required} />}
      <ProjectSharing project={project} onShareCardsChange={onShareCardsChange} />
      {remembered && <ProjectRememberedCommands project={project} {...remembered} />}
    </SettingsRow>
  );
}

export function AddProjectRow({
  path,
  error,
  onPathChange,
  onAdd,
  onChoose,
  computerName,
}: {
  path: string;
  error: string | null;
  onPathChange: (path: string) => void;
  onAdd: (path: string) => void;
  onChoose: () => void;
  computerName: string | null;
}) {
  return (
    <SettingsRow
      key="add-project"
      title={addProjectCopy.title}
      sentence={
        computerName === null
          ? addProjectCopy.sentence
          : `The full path of a folder on ${computerName} that is a git repository.`
      }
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
          {computerName === null && (
            <button type="button" className="btn secondary" onClick={onChoose}>
              Choose folder
            </button>
          )}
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
  remembered?: RememberedCommandsProps;
  required?: ProjectChecksProps;
  secondTarget?: SecondTargetProps;
  tickets?: TicketsProps;
  shared: SharedCardsProps;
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
  computerName: string | null;
}

export function ProjectsSection({
  projects,
  removeState,
  review,
  remembered,
  required,
  secondTarget,
  tickets,
  shared,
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
  computerName,
}: ProjectsSectionProps) {
  const rowProps = {
    removeState,
    onAgentChange: onProjectAgentChange,
    onConfirm: onConfirmRemove,
    onCancel: onCancelRemove,
    onRemove: onRemoveProject,
    review,
    remembered,
    required,
    secondTarget,
    tickets,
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
        computerName={computerName}
      />
      <SharedCardsList {...shared} />
    </>
  );
}
