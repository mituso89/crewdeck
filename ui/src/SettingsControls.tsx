import { useState, type ReactNode } from "react";

import type { ModelChoice } from "./settingsState";

export function ChevronLeft() {
  return (
    <svg width="15" height="15" viewBox="0 0 15 15" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="m9.5 3-4.5 4.5 4.5 4.5" />
    </svg>
  );
}

export function ChevronDown() {
  return (
    <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" aria-hidden="true">
      <path d="m2 3.5 3 3 3-3" />
    </svg>
  );
}

interface RowProps {
  title: ReactNode;
  sentence: string;
  control?: ReactNode;
  children?: ReactNode;
  error?: string | null;
  monoSentence?: boolean;
  below?: ReactNode;
}

export function SettingsRow({ title, sentence, control, children, below, error, monoSentence }: RowProps) {
  return (
    <section className="settings-row">
      <div className="settings-row-line">
        <div className="settings-row-main">
          <div className="settings-row-title">{title}</div>
          <div className={monoSentence ? "settings-row-sentence mono" : "settings-row-sentence"}>{sentence}</div>
          {children}
          {error && <div className="settings-error">{error}</div>}
        </div>
        {control && <div className="settings-control">{control}</div>}
      </div>
      {below}
    </section>
  );
}

interface SwitchProps {
  label: string;
  on: boolean;
  disabled?: boolean;
  onChange: (on: boolean) => void;
}

export function SwitchControl({ label, on, disabled, onChange }: SwitchProps) {
  return (
    <button
      type="button"
      role="switch"
      className="settings-switch"
      aria-checked={on}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!on)}
    >
      <span className="settings-switch-text">{on ? "On" : "Off"}</span>
      <span className="settings-switch-track" />
    </button>
  );
}

interface SelectProps {
  value: string;
  disabled?: boolean;
  mono?: boolean;
  className?: string;
  ariaLabel: string;
  onChange: (value: string) => void;
  children: ReactNode;
}

export function SettingsSelect({ value, disabled, mono, className, ariaLabel, onChange, children }: SelectProps) {
  const classes = ["select-wrap"];
  if (mono) {
    classes.push("mono");
  }
  if (className) {
    classes.push(className);
  }
  return (
    <span className={classes.join(" ")}>
      <select
        className="settings-select"
        value={value}
        disabled={disabled}
        aria-label={ariaLabel}
        onChange={(event) => onChange(event.target.value)}
      >
        {children}
      </select>
      <ChevronDown />
    </span>
  );
}

const typeName = "type-a-name";

interface ModelPickerProps {
  value: string | null;
  choices: ModelChoice[];
  canType: boolean;
  disabled: boolean;
  ariaLabel: string;
  onChange: (model: string | null) => void;
}

export function ModelPicker({ value, choices, canType, disabled, ariaLabel, onChange }: ModelPickerProps) {
  const [typed, setTyped] = useState<string | null>(null);
  const save = () => {
    const model = typed?.trim();
    if (model) {
      onChange(model);
      setTyped(null);
    }
  };
  if (typed !== null) {
    return (
      <span className="model-typing">
        <input
          className="settings-input mono model-name"
          value={typed}
          placeholder="claude-opus-5-6"
          aria-label={`${ariaLabel} name`}
          autoFocus
          onChange={(event) => setTyped(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") {
              save();
            } else if (event.key === "Escape") {
              event.stopPropagation();
              setTyped(null);
            }
          }}
        />
        <button type="button" className="btn primary" disabled={!typed.trim()} onClick={save}>
          Save
        </button>
        <button type="button" className="btn ghost" onClick={() => setTyped(null)}>
          Cancel
        </button>
      </span>
    );
  }
  return (
    <SettingsSelect
      value={value ?? ""}
      disabled={disabled}
      className="model-select"
      ariaLabel={ariaLabel}
      onChange={(next) => (next === typeName ? setTyped("") : onChange(next || null))}
    >
      {choices.map((choice) => (
        <option key={choice.value ?? "automatic"} value={choice.value ?? ""} title={choice.description ?? undefined}>
          {choice.label}
        </option>
      ))}
      {canType && <option value={typeName}>Type a model name…</option>}
    </SettingsSelect>
  );
}

export function CommandToRun({ intro = "Run this in a terminal:", command }: { intro?: ReactNode; command: string }) {
  return (
    <div className="signin-help">
      {intro}
      <code className="command-pill">{command}</code>
      <button type="button" className="copy-btn" onClick={() => void navigator.clipboard.writeText(command)}>
        Copy
      </button>
    </div>
  );
}
