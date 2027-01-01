import type { AgentKind, AgentModelOption, AgentStatus, AgentStatusView, CareLevel, Direction, FinishMode, KeyState, NotificationProblem, Project, ServiceKey, SharedCard, UpdateBlock, UpdateView } from "@contract";

import { dateTime } from "./record";

export type SettingsSection = "general" | "keyboard" | "projects" | "directions" | "agents" | "computers" | "codeHosts" | "hooks" | "serviceKeys";

export interface SettingRowSpec {
  id: string;
  section: SettingsSection;
  title: string;
  sentence: string;
  keywords?: string[];
}

export interface SettingGroup {
  section: SettingsSection;
  rows: SettingRowSpec[];
}

export const settingsSections: SettingsSection[] = [
  "general",
  "keyboard",
  "projects",
  "directions",
  "agents",
  "computers",
  "codeHosts",
  "hooks",
  "serviceKeys",
];

const windowSections: SettingsSection[] = ["keyboard", "computers"];

const windowRows = ["updates"];

export const otherComputerSections = settingsSections.filter((section) => !windowSections.includes(section));

export function belongsToTheWindow({ id, section }: Pick<SettingRowSpec, "id" | "section">): boolean {
  return windowSections.includes(section) || windowRows.includes(id);
}

export function filterSettings(rows: SettingRowSpec[], query: string): SettingGroup[] {
  const needle = query.trim().toLowerCase();
  if (!needle) {
    return [];
  }
  return settingsSections
    .map((section) => ({
      section,
      rows: rows.filter((row) => {
        if (row.section !== section) {
          return false;
        }
        const haystack = [row.title, row.sentence, ...(row.keywords ?? [])].join(" ").toLowerCase();
        return haystack.includes(needle);
      }),
    }))
    .filter((group) => group.rows.length > 0);
}

export interface RowCopy {
  title: string;
  sentence: string;
}

export const crewActionsCopy: RowCopy = {
  title: "Crew actions",
  sentence: "Ask first stops each command and edit until you answer its card, so the crew does only what you approve.",
};

export const notifyCardsCopy: RowCopy = {
  title: "Card notifications",
  sentence: "Shows a system notification when a card needs your answer and the crewdeck window is not in front.",
};

export const notificationProblemNotes: Record<NotificationProblem, string> = {
  noService:
    "crewdeck could not reach a notification service on this computer, so cards show only in the crewdeck window.",
  interopOff:
    "Notifications cannot reach Windows because this WSL system is set not to start Windows programs. Cards show only in the crewdeck window.",
  windowsDriveMissing:
    "Notifications cannot reach Windows because crewdeck found no Windows drive with Windows PowerShell in this WSL system. Cards show only in the crewdeck window.",
  noWindowsDesktop:
    "Notifications cannot reach Windows because this WSL system was not started from the Windows desktop. Start crewdeck from a WSL terminal that you opened on the desktop. Until then, cards show only in the crewdeck window.",
  turnedOffInWindows:
    "Notifications cannot reach Windows because they are turned off there, for all apps or for Windows PowerShell, which sends them for crewdeck. Cards show only in the crewdeck window.",
  windowsFailed:
    "Notifications cannot reach Windows because Windows PowerShell, which sends them for crewdeck, could not run, did not answer in time or reported an error. Cards show only in the crewdeck window.",
};

export const stayAwakeInWslNote =
  "crewdeck runs inside WSL, so it cannot keep Windows awake. Windows can still go to sleep while a crewmate works.";

export const stayAwakeCopy: RowCopy = {
  title: "Stay awake while the crew works",
  sentence: "Stops this computer from going to sleep while a crewmate works on it and it is plugged in. The display can still turn off.",
};

export const updatesCopy: RowCopy = {
  title: "Version and updates",
  sentence: "crewdeck looks for a newer version only when you ask.",
};

export const restartNote =
  "crewdeck downloads the update, closes and opens again. Running agents stop and go on after the restart; a review that is running has to start again.";

export const updateBlockNotes: Record<UpdateBlock, string> = {
  debianPackage:
    "The Debian package cannot update itself. Download the newest .deb from github.com/mituso89/crewdeck/releases and install it with apt.",
  unpackedAppImage:
    "An unpacked AppImage cannot update itself. Start the .AppImage file, or download the newest one from github.com/mituso89/crewdeck/releases.",
  notInstalled: "This copy was not installed from a crewdeck package, so it cannot update itself.",
};

export function updateStatus({ version, block, step }: UpdateView): string {
  if (block) {
    return `crewdeck ${version} is installed.`;
  }
  switch (step.kind) {
    case "idle":
    case "failed":
      return `crewdeck ${version} is installed.`;
    case "checking":
      return `crewdeck ${version} is installed. Looking for a newer version...`;
    case "upToDate":
      return `crewdeck ${version} is installed. There is no newer version.`;
    case "available":
      return `crewdeck ${step.version} is available. You have ${version}.`;
    case "downloading":
      return typeof step.percent !== "number"
        ? `Downloading crewdeck ${step.version}...`
        : `Downloading crewdeck ${step.version}: ${step.percent}%`;
    case "installing":
      return `Installing crewdeck ${step.version}. crewdeck closes and opens again.`;
  }
}

export const addProjectCopy: RowCopy = {
  title: "Add a project",
  sentence:
    "A git repository: a folder that is there already, or an address to clone. Its tasks run on the computer you choose and never move by themselves.",
};

export const assistantAgentCopy: RowCopy = {
  title: "Assistant",
  sentence: "The agent you talk to. Its own file, shell and web tools are off. A change finishes the current turn first.",
};

export const limitedAgents: AgentKind[] = ["devin", "claude"];

export function reviewerAgent(chosen: AgentKind | null, assistant: AgentKind | null): AgentKind {
  return chosen ?? assistant ?? "devin";
}

export function reviewerAgentCopy(assistant: AgentKind | null): RowCopy {
  return {
    title: "Reviewer",
    sentence: `Reads finished work and cannot change it. Automatic follows the assistant, now ${agentTitle(assistant ?? "devin")}.`,
  };
}

export const directionsIntro =
  "Lasting rules for how the crew works, such as what you tell the assistant with \"from now on\". Each new crewmate gets the directions that apply; a change here reaches the next crewmate started, not one already working. Directions are guidance: they never land work, answer a permission card, or skip a review. Do not put passwords or keys in them, because they are sent to the agents and, for cloud workers, to Devin's cloud.";

export const addDirectionCopy: RowCopy = {
  title: "Add a direction",
  sentence: "One rule in plain words, for one project or for all projects.",
};

export function directionScope(direction: Direction, projects: Project[]): string {
  if (!direction.projectId) {
    return "All projects";
  }
  return projects.find((project) => project.id === direction.projectId)?.name ?? "One project";
}

export function directionRowSpecs(directions: Direction[], projects: Project[]): SettingRowSpec[] {
  return [
    ...directions.map((direction) => ({
      id: `direction-${direction.id}`,
      section: "directions" as const,
      title: direction.text,
      sentence: directionScope(direction, projects),
      keywords: ["direction", "rule", "from now on"],
    })),
    {
      id: "add-direction",
      section: "directions",
      ...addDirectionCopy,
      keywords: ["directions", "rule", "guidance", "from now on"],
    },
  ];
}

export const serviceKeysIntro =
  "Keys for services that crewdeck will connect to for you. crewdeck keeps them in this computer's own key store and uses them itself: no agent, card, log or task record gets one, and a saved key is never shown again. The access tokens of your code hosts are in this list too; add those under Code hosts. The addresses and signing keys of your hooks are kept here too.";

export const addServiceKeyCopy: RowCopy = {
  title: "Add a key",
  sentence: "The service it is for, a name you will recognise, and the key itself.",
};

export function serviceKeyTitle({ service, name }: ServiceKey): string {
  return `${service}, ${name}`;
}

export function serviceKeySaved({ updatedAtMs, onlyInMemory }: ServiceKey): string {
  return `${onlyInMemory ? "Added" : "Saved"} ${dateTime(updatedAtMs)}`;
}

export function serviceKeyMemoryNote(reason: string): string {
  return `Kept only until crewdeck quits, because this computer's key store could not be used: ${reason}. After that, add the key again.`;
}

export function serviceKeyRowSpecs(keys: ServiceKey[]): SettingRowSpec[] {
  return [
    ...keys.map((key) => ({
      id: `service-key-${key.id}`,
      section: "serviceKeys" as const,
      title: serviceKeyTitle(key),
      sentence: serviceKeySaved(key),
      keywords: ["key", "secret", "token"],
    })),
    {
      id: "add-service-key",
      section: "serviceKeys",
      ...addServiceKeyCopy,
      keywords: ["key", "secret", "token", "password"],
    },
  ];
}

export const anthropicKeyCopy: RowCopy = {
  title: "Anthropic API key",
  sentence: "A saved key is no longer used for Claude workers. Remove it from this computer's credential store.",
};

export const cloudWorkerNote =
  "Cloud workers run in Devin's cloud. The origin remote must be connected to your own Devin organization and the base branch must be pushed. Cloud workers act without crewdeck permission cards.";

export const finishChoices: { value: FinishMode; label: string }[] = [
  { value: "land", label: "Land here" },
  { value: "pullRequest", label: "Pull request" },
];

export function finishHelp(mode: FinishMode): string {
  if (mode === "pullRequest") {
    return "When a task is finished and reviewed, crewdeck pushes its branch to origin and opens a pull request without asking first. That uploads the task's title, changed files and commit messages. It is merged only when you press Merge on its card. This needs an origin on github.com, with the gh program signed in, or on a GitLab server or an Azure DevOps organization from Settings > Code hosts. GitLab calls it a merge request.";
  }
  return "Finished work is merged on this computer when you press Land. Nothing is pushed. With Pull request instead, crewdeck pushes each finished task branch to origin and opens a pull request on GitHub, GitLab or Azure DevOps without asking first.";
}

export function shareCardsHelp(on: boolean): string {
  if (on) {
    return "Decision and note cards have a Share button. It shows the text first, then puts a copy in a secret GitHub gist that anyone with the link can read. Nothing is sent before you press Create link. Turning this off keeps the links that exist.";
  }
  return "Cards of this project cannot be shared. Turn this on only if its cards may leave this computer.";
}

export interface SharedCardError {
  cardId: string;
  message: string;
}

export function projectCopy(project: Project): RowCopy {
  return { title: project.name, sentence: project.repoPath };
}

function agentSentence(agent: AgentKind, status: AgentStatusView | null, checking: boolean): string {
  if (checking || !status) {
    return "Checking sign-in and models...";
  }
  if (status.status === "signedIn") {
    if (agent === "devin") {
      return "Uses your Devin login.";
    }
    if (agent === "claude") {
      return "Uses your Claude Code login.";
    }
    return "Uses your Codex login.";
  }
  if (status.detail) {
    return status.detail;
  }
  switch (status.status) {
    case "needsSignIn":
      return "Sign in on this computer before using this agent.";
    case "notInstalled":
      return "The agent program is not available.";
    case "checkFailed":
      return "The check did not finish.";
    case "unknown":
      return "crewdeck cannot tell whether this agent is signed in.";
  }
}

export function agentCopy(agent: AgentKind, status: AgentStatusView | null, checking: boolean): RowCopy {
  return { title: agentTitle(agent), sentence: agentSentence(agent, status, checking) };
}

export const agentKinds: AgentKind[] = ["devin", "claude", "codex"];

export function statusForAgent(statuses: AgentStatusView[] | null, agent: AgentKind): AgentStatusView | null {
  return statuses?.find((status) => status.agent === agent) ?? null;
}

export interface SettingRowsInput {
  projects: Project[];
  sharedCards: SharedCard[];
  anthropicKey: KeyState | null;
  statuses: AgentStatusView[] | null;
  checking: boolean;
  assistantAgent: AgentKind | null;
}

export function settingRowSpecs({
  projects,
  sharedCards,
  anthropicKey,
  statuses,
  checking,
  assistantAgent,
}: SettingRowsInput): SettingRowSpec[] {
  const specs: SettingRowSpec[] = [
    {
      id: "crew-actions",
      section: "general",
      ...crewActionsCopy,
      keywords: ["ask first", "permission", "commands", "edits"],
    },
    {
      id: "notify-cards",
      section: "general",
      ...notifyCardsCopy,
      keywords: ["notify", "alert", "desktop"],
    },
    {
      id: "stay-awake",
      section: "general",
      ...stayAwakeCopy,
      keywords: ["power", "battery", "suspend"],
    },
    {
      id: "updates",
      section: "general",
      ...updatesCopy,
      keywords: ["update", "upgrade", "release", "check for updates", "restart"],
    },
    {
      id: "add-project",
      section: "projects",
      ...addProjectCopy,
      keywords: ["folder", "git", "path", "choose", "clone", "address", "runs on", "computer"],
    },
  ];
  for (const project of projects) {
    const copy = projectCopy(project);
    specs.push({
      id: `project-${project.id}`,
      section: "projects",
      ...copy,
      sentence: project.workerLocation === "cloud" ? `${copy.sentence} ${cloudWorkerNote}` : copy.sentence,
      keywords: [
        "project",
        "folder",
        "git",
        "remove",
        "crew agent",
        project.crewAgent,
        "care",
        "quick",
        "default",
        "review",
        "reviewer model",
        ...(project.crewAgent === "claude" ? ["claude builder model"] : []),
        "finish",
        "land",
        "pull request",
        "github",
        "gitlab",
        "azure devops",
        "merge",
        "share cards",
        "gist",
        "link",
        "required checks",
        "second target",
        "tester",
        "tests",
        "check folder",
        "remembered commands",
        "permission",
        ...(project.crewAgent === "devin" ? ["worker", "cloud", "local", "devin cloud"] : []),
      ],
    });
  }
  for (const card of sharedCards) {
    specs.push({
      id: `shared-${card.cardId}`,
      section: "projects",
      title: card.title,
      sentence: card.projectName,
      keywords: ["shared cards", "share", "gist", "remove link", card.account, card.url ?? ""],
    });
  }
  specs.push(
    {
      id: "assistant-agent",
      section: "agents",
      ...assistantAgentCopy,
      keywords: ["agent", "devin", "claude"],
    },
    {
      id: "reviewer-agent",
      section: "agents",
      ...reviewerAgentCopy(assistantAgent),
      keywords: ["agent", "review", "automatic", "devin", "claude"],
    },
  );
  for (const agent of agentKinds) {
    const status = statusForAgent(statuses, agent);
    const keywords = ["agent", "sign in", "install"];
    if (status?.programPath) {
      keywords.push(status.programPath);
    }
    if (status?.installCommand) {
      keywords.push(status.installCommand);
    }
    specs.push({
      id: `agent-${agent}`,
      section: "agents",
      ...agentCopy(agent, status, checking),
      keywords,
    });
  }
  if (anthropicKey !== null) {
    specs.push({
      id: "anthropic-key",
      section: "agents",
      ...anthropicKeyCopy,
      keywords: ["claude", "key", "secret", "anthropic"],
    });
  }
  return specs;
}

export interface SettingsUiState {
  section: SettingsSection;
  query: string;
}

export const initialSettingsUiState: SettingsUiState = { section: "general", query: "" };

export function selectSection(state: SettingsUiState, section: SettingsSection): SettingsUiState {
  return { ...state, section };
}

export function setSettingsQuery(state: SettingsUiState, query: string): SettingsUiState {
  return { ...state, query };
}

export type ChipTone = "accent" | "hot" | "faint" | "danger" | "muted";

export interface StatusChipView {
  label: string;
  tone: ChipTone;
}

export function statusChip(status: AgentStatus | null, checking: boolean): StatusChipView {
  if (checking || status === null) {
    return { label: "Checking...", tone: "muted" };
  }
  switch (status) {
    case "signedIn":
      return { label: "Signed in", tone: "accent" };
    case "needsSignIn":
      return { label: "Needs sign-in", tone: "hot" };
    case "notInstalled":
      return { label: "Not installed", tone: "faint" };
    case "checkFailed":
      return { label: "Couldn't check", tone: "danger" };
    case "unknown":
      return { label: "Unknown", tone: "faint" };
  }
}

export function agentStatusChip(agent: AgentKind, status: AgentStatus | null, checking: boolean): StatusChipView {
  const chip = statusChip(status, checking);
  if (agent === "devin" && status === "needsSignIn" && !checking) {
    return { ...chip, label: "Not signed in" };
  }
  return chip;
}

export interface ModelChoice {
  value: string | null;
  label: string;
  description?: string | null;
}

export function modelChoices(
  saved: string | null | undefined,
  offered: AgentModelOption[],
  checked: boolean,
): ModelChoice[] {
  const choices: ModelChoice[] = [{ value: null, label: "Automatic" }];
  for (const model of offered) {
    choices.push({ value: model.id, label: model.name, description: model.description });
  }
  if (saved && !offered.some((model) => model.id === saved)) {
    choices.push({ value: saved, label: checked ? `${saved} (not offered now)` : saved });
  }
  return choices;
}

const claudeNames = ["claude", "opus", "sonnet", "haiku", "fable"];

function modelNameParts(model: string): string[] {
  return model.toLowerCase().split(/[^a-z0-9]+/);
}

export function knownModelNames(model: string | null, offered: AgentModelOption[]): string[] {
  const resolved = offered.find((option) => option.id === model)?.resolvedModel;
  return [model, resolved].filter((name): name is string => !!name);
}

function isBuilderModel(model: string, offered: AgentModelOption[], builderNames: string[]): boolean {
  return knownModelNames(model, offered).some((name) => builderNames.includes(name));
}

function automaticModelChoices(
  saved: string | null | undefined,
  offered: AgentModelOption[],
  checked: boolean,
): ModelChoice[] {
  const typed = !!saved && modelNameParts(saved).some((part) => claudeNames.includes(part));
  return modelChoices(saved, offered, checked && !typed);
}

export function reviewerModelChoices(
  saved: string | null | undefined,
  offered: AgentModelOption[],
  builderNames: string[],
  checked: boolean,
  reviewer: AgentKind,
): ModelChoice[] {
  const choices = reviewer === "claude" ? automaticModelChoices : modelChoices;
  return choices(
    saved,
    offered.filter((model) => !isBuilderModel(model.id, offered, builderNames)),
    checked,
  );
}

export function builderModelChoices(
  saved: string | null | undefined,
  offered: AgentModelOption[],
  checked: boolean,
): ModelChoice[] {
  return automaticModelChoices(
    saved,
    offered.filter((model) => model.id !== "default"),
    checked,
  );
}

export const modelChangeNote =
  "A model choice applies to the next crewmate or review that starts. Running ones keep their model.";

export const careChoices: { value: CareLevel; label: string }[] = [
  { value: "default", label: "Default" },
  { value: "quick", label: "Quick" },
];

export function reviewHelp(
  { care, workerLocation, reviewerModel }: Pick<Project, "care" | "workerLocation" | "reviewerModel">,
  reviewer: AgentKind,
  status: AgentStatusView | null,
  builderNames: string[],
  checking: boolean,
): string {
  if (care === "quick") {
    return "Finished work is offered without an independent review.";
  }
  const inCloud = workerLocation === "cloud";
  if (!inCloud && reviewerModel && isBuilderModel(reviewerModel, status?.models ?? [], builderNames)) {
    return `The reviewer model ${reviewerModel} is the builder's model, so crewdeck chooses a different one for the review. Pick another, or Automatic.`;
  }
  if (!checking && status && !status.models.some((model) => inCloud || !isBuilderModel(model.id, status.models, builderNames))) {
    return `No other reviewer model is available. Set Care to Quick to skip the review, or check ${agentTitle(reviewer)} in Settings > Agents.`;
  }
  if (inCloud) {
    return "Finished work is reviewed before it is offered. A cloud builder's model can be unknown, so crewdeck may not be able to prove that the reviewer uses a different one.";
  }
  return "Finished work is reviewed before it is offered, by a model different from the builder's. If the list has none, set Care to Quick to skip the review.";
}

export interface ProjectSettingError {
  projectId: string;
  setting?: "secondTarget" | "tickets";
  message: string;
}

export interface ProjectRemoveState {
  confirmingId: string | null;
  error: string | null;
}

export function confirmProjectRemove(projectId: string): ProjectRemoveState {
  return { confirmingId: projectId, error: null };
}

export function clearProjectRemove(): ProjectRemoveState {
  return { confirmingId: null, error: null };
}

export function failProjectRemove(state: ProjectRemoveState, projectId: string, error: string): ProjectRemoveState {
  return state.confirmingId === projectId ? { ...state, error } : state;
}

export function shouldRunAgentChecks(input: {
  modelsVisible: boolean;
  started: boolean;
  running: boolean;
}): boolean {
  return input.modelsVisible && !input.started && !input.running;
}

export function agentTitle(agent: AgentKind): string {
  switch (agent) {
    case "devin":
      return "Devin";
    case "claude":
      return "Claude";
    case "codex":
      return "Codex";
  }
}
