import type { AgentKind, AgentStatusView, KeyState } from "@contract";

import { SettingsRow, SettingsSelect } from "./SettingsControls";
import {
  agentCopy,
  agentStatusChip,
  agentTitle,
  anthropicKeyCopy,
  assistantAgentCopy,
  limitedAgents,
  modelChoices,
  modelPickerDisabled,
  reviewerAgentCopy,
  statusForAgent,
} from "./settingsState";

export function AgentRow({
  agent,
  status,
  checking,
  savedModel,
  onModelChange,
  onCopyCommand,
}: {
  agent: AgentKind;
  status: AgentStatusView | null;
  checking: boolean;
  savedModel: string | null;
  onModelChange: (agent: AgentKind, value: string) => void;
  onCopyCommand: (command: string) => void;
}) {
  const chip = agentStatusChip(agent, status?.status ?? null, checking);
  const choices = modelChoices(savedModel, status?.models ?? [], !checking && status !== null);
  const disabled = modelPickerDisabled(status, checking, savedModel);
  const copy = agentCopy(agent, status, checking);
  return (
    <SettingsRow
      key={agent}
      title={
        <span className="agent-heading">
          {copy.title}
          <span className={`status-chip ${chip.tone}`}>
            <span className="status-dot" />
            {chip.label}
          </span>
        </span>
      }
      sentence={copy.sentence}
      control={
        <>
          <span className="control-label">Model</span>
          <SettingsSelect
            value={savedModel ?? ""}
            disabled={disabled}
            className="model-select"
            ariaLabel={`${agentTitle(agent)} model`}
            onChange={(value) => onModelChange(agent, value)}
          >
            {choices.map((choice) => (
              <option key={choice.value ?? "default"} value={choice.value ?? ""} title={choice.description ?? undefined}>
                {choice.label}
              </option>
            ))}
          </SettingsSelect>
        </>
      }
    >
      {!checking && status?.programPath && (
        <div className="agent-path mono" title={status.programPath}>
          {status.programPath}
        </div>
      )}
      {agent === "claude" && (
        <div className="agent-warning">Agent settings can approve reads or shell commands without asking crewdeck.</div>
      )}
      {agent === "codex" && <div className="agent-warning">Shell commands run by Codex builders are not confined by crewdeck.</div>}
      {!checking && status?.status === "needsSignIn" && status.signInCommand && (
        <div className="signin-help">
          Run this in a terminal:
          <code className="command-pill">{status.signInCommand}</code>
          <button type="button" className="copy-btn" onClick={() => onCopyCommand(status.signInCommand ?? "")}>
            Copy
          </button>
        </div>
      )}
      {!checking && status?.status === "notInstalled" && status.installCommand && (
        <div className="signin-help">
          Install with:
          <code className="command-pill">{status.installCommand}</code>
          <button type="button" className="copy-btn" onClick={() => onCopyCommand(status.installCommand ?? "")}>
            Copy
          </button>
        </div>
      )}
    </SettingsRow>
  );
}

export interface SeatProps {
  assistantAgent: AgentKind | null;
  reviewerAgent: AgentKind | null;
  onAssistantChange: (agent: AgentKind) => void;
  onReviewerChange: (agent: AgentKind | null) => void;
}

const limitedAgentOptions = limitedAgents.map((agent) => (
  <option key={agent} value={agent}>
    {agentTitle(agent)}
  </option>
));

export function AssistantAgentRow({ assistantAgent, onAssistantChange }: SeatProps) {
  return (
    <SettingsRow
      title={assistantAgentCopy.title}
      sentence={assistantAgentCopy.sentence}
      control={
        <SettingsSelect
          value={assistantAgent ?? ""}
          ariaLabel="Assistant agent"
          onChange={(value) => value && onAssistantChange(value as AgentKind)}
        >
          {assistantAgent === null && <option value="">Not chosen yet</option>}
          {limitedAgentOptions}
        </SettingsSelect>
      }
    />
  );
}

export function ReviewerAgentRow({ assistantAgent, reviewerAgent, onReviewerChange }: SeatProps) {
  const copy = reviewerAgentCopy(assistantAgent);
  return (
    <SettingsRow
      title={copy.title}
      sentence={copy.sentence}
      control={
        <SettingsSelect
          value={reviewerAgent ?? ""}
          ariaLabel="Reviewer agent"
          onChange={(value) => onReviewerChange((value || null) as AgentKind | null)}
        >
          <option value="">Automatic</option>
          {limitedAgentOptions}
        </SettingsSelect>
      }
    />
  );
}

function keyStateLabel(state: KeyState): string {
  switch (state) {
    case "saved":
      return "Key saved";
    case "unavailable":
      return "Credential store unavailable";
  }
}

export function AnthropicKeyRow({
  keyState,
  error,
  onRemove,
}: {
  keyState: KeyState;
  error: string | null;
  onRemove: () => void;
}) {
  return (
    <SettingsRow
      key="anthropic-key"
      title={anthropicKeyCopy.title}
      sentence={anthropicKeyCopy.sentence}
      error={error}
      control={
        <>
          <span className={keyState === "unavailable" ? "key-state hot" : "key-state"}>{keyStateLabel(keyState)}</span>
          <button type="button" className="btn ghost" onClick={onRemove}>
            Remove
          </button>
        </>
      }
    />
  );
}

export interface AgentsSectionProps {
  seats: SeatProps;
  statuses: AgentStatusView[] | null;
  checking: boolean;
  savedModels: Partial<Record<AgentKind, string | null>>;
  keyState: KeyState | null;
  keyError: string | null;
  onModelChange: (agent: AgentKind, value: string) => void;
  onCopyCommand: (command: string) => void;
  onRemoveKey: () => void;
}

export function AgentsSection(props: AgentsSectionProps) {
  const agentRow = (agent: AgentKind) => (
    <AgentRow
      key={agent}
      agent={agent}
      status={statusForAgent(props.statuses, agent)}
      checking={props.checking}
      savedModel={props.savedModels[agent] ?? null}
      onModelChange={props.onModelChange}
      onCopyCommand={props.onCopyCommand}
    />
  );
  return (
    <>
      <AssistantAgentRow {...props.seats} />
      <ReviewerAgentRow {...props.seats} />
      {agentRow("devin")}
      {agentRow("claude")}
      {props.keyState && <AnthropicKeyRow keyState={props.keyState} error={props.keyError} onRemove={props.onRemoveKey} />}
      {agentRow("codex")}
    </>
  );
}
