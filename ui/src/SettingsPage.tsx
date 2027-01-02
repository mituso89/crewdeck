import { type ReactNode, useCallback, useContext, useEffect, useMemo, useRef, useState } from "react";

import type { AgentKind, AgentStatusView, OtherComputer, Project } from "@contract";

import { AgentRow, AgentsSection, AnthropicKeyRow, AssistantAgentRow, ReviewerAgentRow } from "./SettingsAgents";
import { AddCodeHostRow, CodeHostRow, CodeHostsSection } from "./SettingsCodeHosts";
import { AddComputerRow, ComputerRow, ComputersSection, LetComputersInRow } from "./SettingsComputers";
import { AddDirectionRow, DirectionRow, DirectionsSection } from "./SettingsDirections";
import { CrewActionsRow, GeneralSection, NotifyCardsRow, StayAwakeRow } from "./SettingsGeneral";
import { KeyboardSection, ResetAllKeysButton } from "./SettingsKeyboard";
import { UpdatesRow } from "./SettingsUpdates";
import { ProjectRow, ProjectsSection } from "./SettingsProjects";
import { AddHookRow, HookRow, HooksSection } from "./SettingsHooks";
import { AddServiceKeyRow, ServiceKeyRow, ServiceKeysSection } from "./SettingsServiceKeys";
import { RemoteAccessOff } from "./SettingsRemoteAccess";
import { AddProjectRow, type PlaceProjectAt, PlacingNotice, type PlacingResult } from "./SettingsRunsOn";
import { placeInText } from "./runsOn";
import { SettingsPlace, SettingsPlaceNote } from "./SettingsPlace";
import { SharedCardRow } from "./SettingsSharedCards";
import { addCodeHostRowId, codeHostKindList, codeHostRowSpecs } from "./codeHosts";
import { computerRowSpecs } from "./computers";
import { CoreOf, useCore } from "./core";
import { errorText } from "./ipc";
import { OthersContext, type PlacedProject } from "./others";
import { KeyTip, useShortcuts } from "./Shortcuts";
import { ChevronLeft } from "./SettingsControls";
import {
  agentKinds,
  belongsToTheWindow,
  directionRowSpecs,
  filterSettings,
  initialSettingsUiState,
  otherComputerSections,
  selectSection,
  serviceKeyRowSpecs,
  setSettingsQuery,
  settingRowSpecs,
  settingsSections,
  shouldRunAgentChecks,
  reviewerAgent,
  statusForAgent,
  type SettingsSection,
} from "./settingsState";
import { hookRowSpecs } from "./hooksState";
import { useCodeHosts } from "./useCodeHosts";
import { useComputers } from "./useComputers";
import { useDirections } from "./useDirections";
import { useHooks } from "./useHooks";
import { useRemoteAccess } from "./useRemoteAccess";
import { useServiceKeys } from "./useServiceKeys";
import { useSettingsActions } from "./useSettingsActions";

function sectionTitle(name: SettingsSection): string {
  switch (name) {
    case "general":
      return "General";
    case "keyboard":
      return "Keyboard";
    case "projects":
      return "Projects";
    case "directions":
      return "Directions";
    case "agents":
      return "Agents";
    case "computers":
      return "Computers";
    case "codeHosts":
      return "Code hosts";
    case "hooks":
      return "Hooks";
    case "serviceKeys":
      return "Service keys";
  }
}

interface SettingsPageProps {
  initialSection: SettingsSection;
  onClose: () => void;
  onProjectAdded?: () => void;
  onProjectPlaced?: (placed: PlacedProject) => void;
  onPlacingFailed?: (text: string) => void;
}

export function SettingsPage({ initialSection, ...page }: SettingsPageProps) {
  const computers = useContext(OthersContext).list;
  const [chosenId, setChosenId] = useState<string | null>(null);
  const [section, setSection] = useState(initialSection);
  const computer = computers.find(({ id }) => id === chosenId) ?? null;
  const place = <SettingsPlace computers={computers} computer={computer} onChoose={setChosenId} />;
  return (
    <CoreOf computer={computer}>
      <SettingsOf
        key={computer?.id ?? "here"}
        {...page}
        initialSection={computer && !otherComputerSections.includes(section) ? "general" : section}
        onSection={setSection}
        computer={computer}
        place={place}
      />
    </CoreOf>
  );
}

interface SettingsOfProps extends SettingsPageProps {
  onSection: (section: SettingsSection) => void;
  computer: OtherComputer | null;
  place: ReactNode;
}

function SettingsOf({ initialSection, onClose, onProjectAdded, onProjectPlaced, onPlacingFailed, onSection, computer, place }: SettingsOfProps) {
  const others = useContext(OthersContext);
  const { checkAgents } = useCore();
  const isHere = computer === null;
  const away = computer !== null && !computer.reachable;
  const sections = isHere ? settingsSections : otherComputerSections;
  const [ui, setUi] = useState(() => selectSection(initialSettingsUiState, initialSection));
  const [statuses, setStatuses] = useState<AgentStatusView[] | null>(null);
  const [checking, setChecking] = useState(false);
  const [checksStarted, setChecksStarted] = useState(false);
  const checkSeq = useRef(0);
  const { clicked } = useShortcuts();

  const directions = useDirections();
  const computers = useComputers();
  const offReason = useRemoteAccess();
  const codeHosts = useCodeHosts();
  const hooks = useHooks();
  const serviceKeys = useServiceKeys();
  const {
    view,
    actionError,
    removeState,
    projectSettingError,
    keyError,
    reload,
    changeSwitch,
    changeProjectAgent,
    changeWorkerLocation,
    changeFinishMode,
    saveSecondTarget,
    turnOffSecondTarget,
    saveTickets,
    turnOffTickets,
    changeShareCards,
    removingLink,
    linkError,
    removeLink,
    placeProject,
    confirmRemoveProject,
    changeAssistantAgent,
    changeReviewerAgent,
    changeCare,
    changeReviewerModel,
    changeBuilderModel,
    rememberProjectCommand,
    forgetProjectCommand,
    addCheck,
    changeCheckMinutes,
    deleteCheck,
    cleanChecks,
    startRemoveProject,
    cancelRemoveProject,
    removeKey,
    copySignInCommand,
  } = useSettingsActions(computer?.id ?? null);

  const runChecks = useCallback(() => {
    checkSeq.current += 1;
    const seq = checkSeq.current;
    const latest = () => seq === checkSeq.current;
    setChecking(true);
    setChecksStarted(true);
    checkAgents()
      .then((next) => {
        if (latest()) {
          setStatuses(next);
        }
      })
      .catch((cause: unknown) => {
        if (!latest()) {
          return;
        }
        const detail = errorText(cause);
        setStatuses(
          agentKinds.map((agent) => ({
            agent,
            status: "checkFailed" as const,
            detail,
            models: [],
          })),
        );
      })
      .finally(() => {
        if (latest()) {
          setChecking(false);
          void reload();
        }
      });
  }, [reload, checkAgents]);

  const [runsOnNotice, setRunsOnNotice] = useState<PlacingResult | null>(null);
  const computerChanged = useCallback(
    (placed: PlacedProject) => {
      setRunsOnNotice({ text: placed.notice });
      onProjectPlaced?.(placed);
      void reload();
    },
    [reload, onProjectPlaced],
  );
  const placingFailed = useCallback(
    (text: string) => {
      setRunsOnNotice({ text });
      onPlacingFailed?.(text);
    },
    [onPlacingFailed],
  );
  const addProjectAt: PlaceProjectAt = async (computerId, source) => {
    const project = await placeProject(computerId, source);
    if (project) {
      const added = `${project.name} was added.`;
      const isElsewhere = computerId !== (computer?.id ?? null);
      const notice = isElsewhere ? `${added} It runs on ${placeInText(others.list, computerId)}.` : added;
      computerChanged({ project, computerId, notice, movedId: null });
    }
  };

  const section = ui.section;
  const query = ui.query;

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") {
        return;
      }
      event.preventDefault();
      onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const rowSpecs = useMemo(
    () => [
      ...settingRowSpecs({
        projects: view?.projects ?? [],
        sharedCards: view?.sharedCards ?? [],
        anthropicKey: view?.anthropicKey ?? null,
        statuses,
        checking,
        assistantAgent: view?.assistantAgent ?? null,
      }),
      ...directionRowSpecs(directions.list ?? [], view?.projects ?? []),
      ...computerRowSpecs(computers.list ?? [], offReason),
      ...codeHostRowSpecs(codeHosts.list ?? []),
      ...hookRowSpecs(hooks.list ?? [], view?.projects ?? []),
      ...serviceKeyRowSpecs(serviceKeys.list ?? []),
    ].filter((row) => isHere || !belongsToTheWindow(row)),
    [isHere, view, statuses, checking, directions.list, computers.list, offReason, codeHosts.list, hooks.list, serviceKeys.list],
  );
  const searchActive = query.trim().length > 0;
  const groups = useMemo(() => filterSettings(rowSpecs, query), [rowSpecs, query]);
  const hasProjects = (view?.projects.length ?? 0) > 0;
  const modelsVisible = searchActive
    ? groups.some((group) => group.section === "agents" || group.rows.some((row) => row.id.startsWith("project-")))
    : section === "agents" || (section === "projects" && hasProjects);

  useEffect(() => {
    if (!away && shouldRunAgentChecks({ modelsVisible, started: checksStarted, running: checking })) {
      runChecks();
    }
  }, [away, modelsVisible, checksStarted, checking, runChecks]);

  const reviewer = reviewerAgent(view?.reviewerAgent ?? null, view?.assistantAgent ?? null);
  const seats = {
    assistantAgent: view?.assistantAgent ?? null,
    reviewerAgent: view?.reviewerAgent ?? null,
    onAssistantChange: changeAssistantAgent,
    onReviewerChange: changeReviewerAgent,
  };

  const review = {
    crewModels: view?.crewModels ?? [],
    reviewer,
    reviewerStatus: statusForAgent(statuses, reviewer),
    checking,
    settingError: projectSettingError,
    onCareChange: changeCare,
    onReviewerModelChange: changeReviewerModel,
    onBuilderModelChange: changeBuilderModel,
    onFinishModeChange: changeFinishMode,
    onShareCardsChange: changeShareCards,
  };

  const shared = {
    cards: view?.sharedCards ?? [],
    creating: view?.creatingLink ?? null,
    removing: removingLink,
    error: linkError,
    onRemove: removeLink,
  };

  const remembered = {
    commands: view?.rememberedCommands ?? [],
    onRemember: rememberProjectCommand,
    onForget: forgetProjectCommand,
  };

  const required = {
    checks: view?.projectChecks ?? [],
    onAdd: addCheck,
    onMinutesChange: changeCheckMinutes,
    onDelete: deleteCheck,
    onClean: cleanChecks,
  };

  const secondTarget = {
    targets: view?.secondTargets ?? [],
    onSave: saveSecondTarget,
    onRemove: turnOffSecondTarget,
  };

  const tickets = {
    settings: view?.ticketSettings ?? [],
    hosts: codeHosts.list ?? [],
    onSave: saveTickets,
    onRemove: turnOffTickets,
  };
  const runsOn = { computer, onChanged: computerChanged, onFailedLater: placingFailed };
  const adding = { computer, onAdd: addProjectAt, onAdded: onProjectAdded, onFailedLater: placingFailed };

  const projectRowProps = {
    review,
    remembered,
    required,
    secondTarget,
    tickets,
    removeState,
    onAgentChange: changeProjectAgent,
    onConfirm: startRemoveProject,
    onCancel: cancelRemoveProject,
    onRemove: confirmRemoveProject,
    onWorkerLocationChange: changeWorkerLocation,
    runsOn,
  };

  const agentsProps = {
    seats,
    statuses,
    checking,
    keyState: view?.anthropicKey ?? null,
    keyError,
    onCopyCommand: copySignInCommand,
    onRemoveKey: removeKey,
  };

  const renderRow = (id: string) => {
    if (!view) {
      return null;
    }
    if (id === "crew-actions") {
      return <CrewActionsRow key={id} />;
    }
    if (id === "assistant-agent") {
      return <AssistantAgentRow key={id} {...seats} />;
    }
    if (id === "reviewer-agent") {
      return <ReviewerAgentRow key={id} {...seats} />;
    }
    if (id === "notify-cards") {
      return <NotifyCardsRow key={id} view={view} onSwitch={changeSwitch} />;
    }
    if (id === "stay-awake") {
      return <StayAwakeRow key={id} view={view} onSwitch={changeSwitch} />;
    }
    if (id === "remote-access-off") {
      return offReason === null ? null : <RemoteAccessOff key={id} reason={offReason} />;
    }
    if (id === "let-computers-in") {
      return <LetComputersInRow key={id} view={view} offReason={offReason} onSwitch={changeSwitch} />;
    }
    if (id === "updates") {
      return <UpdatesRow key={id} />;
    }
    if (id === "add-project") {
      return (
        <AddProjectRow key={id} {...adding} />
      );
    }
    if (id === "add-direction") {
      return <AddDirectionRow key={id} projects={view.projects} actions={directions} />;
    }
    if (id.startsWith("direction-")) {
      const direction = directions.list?.find((candidate) => `direction-${candidate.id}` === id);
      return direction ? (
        <DirectionRow key={id} direction={direction} projects={view.projects} actions={directions} />
      ) : null;
    }
    if (id === "add-computer") {
      return <AddComputerRow key={id} actions={computers} />;
    }
    if (id.startsWith("computer-")) {
      const computer = computers.list?.find((candidate) => `computer-${candidate.id}` === id);
      return computer ? <ComputerRow key={id} computer={computer} offReason={offReason} actions={computers} /> : null;
    }
    const newHostKind = codeHostKindList.find((kind) => addCodeHostRowId(kind) === id);
    if (newHostKind) {
      return <AddCodeHostRow key={id} kind={newHostKind} actions={codeHosts} />;
    }
    if (id.startsWith("code-host-")) {
      const host = codeHosts.list?.find((candidate) => `code-host-${candidate.id}` === id);
      return host ? <CodeHostRow key={id} host={host} actions={codeHosts} /> : null;
    }
    if (id === "add-hook") {
      return <AddHookRow key={id} projects={view.projects} actions={hooks} />;
    }
    if (id.startsWith("hook-")) {
      const hook = hooks.list?.find((candidate) => `hook-${candidate.id}` === id);
      return hook ? <HookRow key={id} hook={hook} projects={view.projects} actions={hooks} /> : null;
    }
    if (id === "add-service-key") {
      return <AddServiceKeyRow key={id} actions={serviceKeys} />;
    }
    if (id.startsWith("service-key-")) {
      const serviceKey = serviceKeys.list?.find((candidate) => `service-key-${candidate.id}` === id);
      return serviceKey ? <ServiceKeyRow key={id} serviceKey={serviceKey} actions={serviceKeys} /> : null;
    }
    if (id === "anthropic-key") {
      if (!view.anthropicKey) {
        return null;
      }
      return <AnthropicKeyRow key={id} keyState={view.anthropicKey} error={keyError} onRemove={removeKey} />;
    }
    if (id.startsWith("project-")) {
      const project = view.projects.find((candidate: Project) => `project-${candidate.id}` === id);
      return project ? (
        <ProjectRow
          key={id}
          project={project}
          agentStatus={statusForAgent(statuses, project.crewAgent)}
          {...projectRowProps}
        />
      ) : null;
    }
    if (id.startsWith("shared-")) {
      const card = shared.cards.find((candidate) => `shared-${candidate.cardId}` === id);
      return card ? <SharedCardRow key={id} card={card} {...shared} /> : null;
    }
    if (id.startsWith("agent-")) {
      const agent = id.slice("agent-".length) as AgentKind;
      return (
        <AgentRow
          key={id}
          agent={agent}
          status={statusForAgent(statuses, agent)}
          checking={checking}
          onCopyCommand={copySignInCommand}
        />
      );
    }
    return null;
  };

  const sectionHeading = (name: SettingsSection) => (
    <div className="settings-section-heading" key={`${name}-heading`}>
      <span>{sectionTitle(name)}</span>
      {name === "agents" && (
        <button type="button" className="btn ghost small" disabled={checking} onClick={runChecks}>
          Check again
        </button>
      )}
      {name === "keyboard" && <ResetAllKeysButton />}
    </div>
  );

  return (
    <main className="settings-page">
      <header className="settings-header">
        <button
          type="button"
          className="back-btn"
          aria-label="Back"
          onClick={(event) => {
            clicked("settings.close", event);
            onClose();
          }}
        >
          <ChevronLeft />
          <KeyTip id="settings.close" name="Back" />
        </button>
        <div className="settings-title">Settings</div>
      </header>
      <div className="settings-body">
        <nav className="settings-nav" aria-label="Settings sections">
          <input
            className="settings-input settings-find"
            value={query}
            placeholder="Find a setting"
            aria-label="Find a setting"
            onChange={(event) => setUi((current) => setSettingsQuery(current, event.target.value))}
          />
          {place}
          {sections.map((name) => (
            <button
              key={name}
              type="button"
              className={!searchActive && section === name ? "settings-nav-item active" : "settings-nav-item"}
              onClick={() => {
                setUi((current) => selectSection(current, name));
                onSection(name);
              }}
            >
              {sectionTitle(name)}
            </button>
          ))}
        </nav>
        <div className="settings-content">
          {computer && <SettingsPlaceNote computer={computer} isLoaded={view !== null} now={Date.now()} />}
          {!away && actionError && <div className="settings-error settings-page-error">{actionError}</div>}
          {!view && !actionError && !away && <div className="settings-loading">Loading settings...</div>}
          <fieldset className="settings-fields" disabled={away}>
          {view && runsOnNotice && (searchActive || section === "projects") && <PlacingNotice result={runsOnNotice} />}
          {view && searchActive && (
            groups.length === 0 ? (
              <div className="settings-empty">No setting matches</div>
            ) : (
              groups.map((group) => (
                <div className="settings-group" key={group.section}>
                  {sectionHeading(group.section)}
                  {group.rows.map((row) => renderRow(row.id))}
                </div>
              ))
            )
          )}
          {view && !searchActive && (
            <div className="settings-group">
              {sectionHeading(section)}
              {section === "general" && <GeneralSection view={view} isHere={isHere} onSwitch={changeSwitch} />}
              {section === "keyboard" && <KeyboardSection />}
              {section === "projects" && (
                <ProjectsSection
                  projects={view.projects}
                  removeState={removeState}
                  review={review}
                  remembered={remembered}
                  required={required}
                  secondTarget={secondTarget}
                  tickets={tickets}
                  shared={shared}
                  statuses={statuses}
                  onProjectAgentChange={changeProjectAgent}
                  onConfirmRemove={startRemoveProject}
                  onCancelRemove={cancelRemoveProject}
                  onRemoveProject={confirmRemoveProject}
                  adding={adding}
                  onWorkerLocationChange={changeWorkerLocation}
                  runsOn={runsOn}
                />
              )}
              {section === "directions" && <DirectionsSection projects={view.projects} actions={directions} />}
              {section === "agents" && <AgentsSection {...agentsProps} />}
              {section === "computers" && (
                <ComputersSection view={view} offReason={offReason} onSwitch={changeSwitch} actions={computers} />
              )}
              {section === "codeHosts" && <CodeHostsSection actions={codeHosts} />}
              {section === "hooks" && <HooksSection projects={view.projects} actions={hooks} />}
              {section === "serviceKeys" && <ServiceKeysSection actions={serviceKeys} />}
            </div>
          )}
          </fieldset>
        </div>
      </div>
    </main>
  );
}
