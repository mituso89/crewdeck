import type { AgentKind, AgentStatusView, KeyState } from "@contract";

import { SettingsRow, SettingsSelect } from "./SettingsControls";
import {
  agentCopy,
  agentStatusChip,
  agentTitle,
  anthropicKeyCopy,
  modelChoices,
  modelPickerDisabled,
  statusForAgent,
} from "./settingsState";

export function AgentCommand({
  status,
  onCopy,
}: {
  status: AgentStatusView;
  onCopy: (command: string) => void;
}) {
  const [lead, command] =
    status.status === "needsSignIn"
      ? ["Run this in a terminal:", status.signInCommand]
      : status.status === "notInstalled"
        ? ["Install with:", status.installCommand]
        : [null, null];
  if (!command) {
    return null;
  }
  return (
    <div className="signin-help">
      {lead}
      <code className="command-pill">{command}</code>
      <button type="button" className="copy-btn" onClick={() => onCopy(command)}>
        Copy
      </button>
    </div>
  );
}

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
      {!checking && status && <AgentCommand status={status} onCopy={onCopyCommand} />}
    </SettingsRow>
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
      {agentRow("devin")}
      {agentRow("claude")}
      {props.keyState && <AnthropicKeyRow keyState={props.keyState} error={props.keyError} onRemove={props.onRemoveKey} />}
      {agentRow("codex")}
    </>
  );
}
