import type { RefObject } from "react";

import type { AgentKind, AgentStatusView, ClaudeSignIn, KeyState } from "@contract";

import { SettingsRow, SettingsSelect } from "./SettingsControls";
import {
  agentCopy,
  agentStatusChip,
  agentTitle,
  anthropicKeyCopy,
  claudeSignInCopy,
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

export function ClaudeSignInRow({
  value,
  onChange,
}: {
  value: ClaudeSignIn;
  onChange: (value: string) => void;
}) {
  return (
    <SettingsRow
      key="claude-sign-in"
      title={claudeSignInCopy.title}
      sentence={claudeSignInCopy.sentence}
      control={
        <SettingsSelect value={value} ariaLabel="Claude sign-in" onChange={onChange}>
          <option value="subscription">Claude subscription (your Claude Code login)</option>
          <option value="apiKey">Anthropic API key</option>
        </SettingsSelect>
      }
    />
  );
}

function keyStateLabel(state: KeyState): string {
  switch (state) {
    case "saved":
      return "Key saved";
    case "missing":
      return "No key";
    case "unavailable":
      return "Credential store unavailable";
  }
}

export function AnthropicKeyRow({
  keyState,
  editorOpen,
  error,
  inputRef,
  onOpen,
  onCancel,
  onSave,
  onRemove,
}: {
  keyState: KeyState;
  editorOpen: boolean;
  error: string | null;
  inputRef: RefObject<HTMLInputElement | null>;
  onOpen: () => void;
  onCancel: () => void;
  onSave: () => void;
  onRemove: () => void;
}) {
  const saved = keyState === "saved";
  return (
    <SettingsRow
      key="anthropic-key"
      title={anthropicKeyCopy.title}
      sentence={anthropicKeyCopy.sentence}
      error={error}
      control={
        editorOpen ? (
          <>
            <input
              ref={inputRef}
              className="settings-input mono key-input"
              type="password"
              autoComplete="off"
              spellCheck={false}
              placeholder="Paste your Anthropic API key"
              aria-label="Anthropic API key"
              autoFocus
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  onSave();
                }
              }}
            />
            <button type="button" className="btn primary" onClick={onSave}>
              Save
            </button>
            <button type="button" className="btn ghost" onClick={onCancel}>
              Cancel
            </button>
          </>
        ) : (
          <>
            <span className={keyState === "unavailable" ? "key-state hot" : "key-state"}>{keyStateLabel(keyState)}</span>
            <button type="button" className="btn secondary" onClick={onOpen}>
              {saved ? "Replace key" : "Add key"}
            </button>
            {saved && (
              <button type="button" className="btn ghost" onClick={onRemove}>
                Remove
              </button>
            )}
          </>
        )
      }
    />
  );
}

export interface AgentsSectionProps {
  statuses: AgentStatusView[] | null;
  checking: boolean;
  claudeSignIn: ClaudeSignIn;
  savedModels: Partial<Record<AgentKind, string | null>>;
  keyState: KeyState;
  keyEditorOpen: boolean;
  keyError: string | null;
  keyInputRef: RefObject<HTMLInputElement | null>;
  onModelChange: (agent: AgentKind, value: string) => void;
  onCopyCommand: (command: string) => void;
  onClaudeSignInChange: (value: string) => void;
  onOpenKeyEditor: () => void;
  onCancelKeyEditor: () => void;
  onSaveKey: () => void;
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
      <ClaudeSignInRow value={props.claudeSignIn} onChange={props.onClaudeSignInChange} />
      {props.claudeSignIn === "apiKey" && (
        <AnthropicKeyRow
          keyState={props.keyState}
          editorOpen={props.keyEditorOpen}
          error={props.keyError}
          inputRef={props.keyInputRef}
          onOpen={props.onOpenKeyEditor}
          onCancel={props.onCancelKeyEditor}
          onSave={props.onSaveKey}
          onRemove={props.onRemoveKey}
        />
      )}
      {agentRow("codex")}
    </>
  );
}
