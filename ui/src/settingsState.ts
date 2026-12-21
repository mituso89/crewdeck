import type { AgentKind, AgentModelOption, AgentStatus, AgentStatusView, ClaudeSignIn, Project } from "@contract";

import { commandSpecs, type StaticCommandId } from "./commands";

export type SettingsSection = "general" | "keyboard" | "projects" | "agents";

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

export const settingsSections: SettingsSection[] = ["general", "keyboard", "projects", "agents"];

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

export const addProjectCopy: RowCopy = {
  title: "Add a project",
  sentence: "A folder on this computer that is a git repository.",
};

export const claudeSignInCopy: RowCopy = {
  title: "Claude sign-in",
  sentence: "Choose whether Claude uses your Claude login or an Anthropic API key.",
};

export const anthropicKeyCopy: RowCopy = {
  title: "Anthropic API key",
  sentence: "Kept only in this computer's credential store, never shown again.",
};

export function keyRowSentence(keys: string | null, defaultKeys: string | null, changed: boolean): string {
  if (changed) {
    return defaultKeys ? `Changed; the default is ${defaultKeys}.` : "Changed; no key by default.";
  }
  if (keys) {
    return "The default key.";
  }
  return "No key by default; find it with command search.";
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
  claudeSignIn: ClaudeSignIn;
  statuses: AgentStatusView[] | null;
  checking: boolean;
  keyRow?: (id: StaticCommandId) => KeyRowCopy;
}

export interface KeyRowCopy extends RowCopy {
  keys: string | null;
}

export function settingRowSpecs({
  projects,
  claudeSignIn,
  statuses,
  checking,
  keyRow,
}: SettingRowsInput): SettingRowSpec[] {
  const specs: SettingRowSpec[] = [
    {
      id: "crew-actions",
      section: "general",
      ...crewActionsCopy,
      keywords: ["ask first", "permission", "commands", "edits"],
    },
    {
      id: "add-project",
      section: "projects",
      ...addProjectCopy,
      keywords: ["folder", "git", "path", "choose"],
    },
    {
      id: "claude-sign-in",
      section: "agents",
      ...claudeSignInCopy,
      keywords: ["subscription", "api key", "anthropic"],
    },
  ];
  for (const project of projects) {
    specs.push({
      id: `project-${project.id}`,
      section: "projects",
      ...projectCopy(project),
      keywords: ["project", "folder", "git", "remove"],
    });
  }
  for (const agent of agentKinds) {
    const status = statusForAgent(statuses, agent);
    const keywords = ["agent", "model", "sign in", "install"];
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
  for (const spec of keyRow ? commandSpecs : []) {
    const copy = keyRow?.(spec.id);
    if (!copy) {
      continue;
    }
    specs.push({
      id: `key-${spec.id}`,
      section: "keyboard",
      title: copy.title,
      sentence: copy.sentence,
      keywords: ["keyboard", "shortcut", "key", copy.keys ?? "no key"],
    });
  }
  if (claudeSignIn === "apiKey") {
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

export type EscapeAction = "close-editor" | "close-settings";

export function escapeAction(keyEditorOpen: boolean): EscapeAction {
  return keyEditorOpen ? "close-editor" : "close-settings";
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
  const choices: ModelChoice[] = [{ value: null, label: "Agent default" }];
  for (const model of offered) {
    choices.push({ value: model.id, label: model.name, description: model.description });
  }
  if (saved && !offered.some((model) => model.id === saved)) {
    choices.push({ value: saved, label: checked ? `${saved} (not offered now)` : saved });
  }
  return choices;
}

export function modelPickerDisabled(
  status: AgentStatusView | null,
  checking: boolean,
  savedModel: string | null | undefined,
): boolean {
  return checking || ((status?.models.length ?? 0) === 0 && !savedModel);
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
  agentsVisible: boolean;
  started: boolean;
  running: boolean;
}): boolean {
  return input.agentsVisible && !input.started && !input.running;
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
