import type { AgentKind, AgentStatusView, KeyState } from "@contract";

import { SettingsRow, SettingsSelect } from "./SettingsControls";
import { runsOnWindows } from "./keymap";
import {
  agentCopy,
  agentStatusChip,
  agentTitle,
  anthropicKeyCopy,
  modelChoices,
  modelPickerDisabled,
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
      {agent === "codex" && (
        <div className="agent-warning">
          {runsOnWindows()
            ? "Codex builders are not sandboxed on Windows by default. Permission cards are the only check, and rules in your Codex configuration can run shell commands without asking crewdeck."
            : "Codex builders run in a sandbox. Rules in your Codex configuration can run shell commands outside it without asking crewdeck."}
        </div>
      )}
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
