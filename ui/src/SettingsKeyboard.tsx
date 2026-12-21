import { type KeyboardEvent, useState } from "react";

import { type BindingPlan, isChanged, planBind, planClear, planReset, planResetAll } from "./bindings";
import { commandSpec, commandSpecs, type StaticCommandId } from "./commands";
import { chordFromEvent, chordProblem, formatChord } from "./keymap";
import { SettingsRow } from "./SettingsControls";
import { type KeyRowCopy, keyRowSentence } from "./settingsState";
import { type ShortcutsValue, useShortcuts } from "./Shortcuts";
import { errorMessage } from "./useSettingsActions";

interface Pending {
  plan: BindingPlan;
  message: string;
  confirm: string;
}

export function keyRowCopy(value: ShortcutsValue, id: StaticCommandId): KeyRowCopy {
  const spec = commandSpec(id);
  const keys = value.hint(id);
  const defaultKeys = spec?.defaultKeys ? formatChord(spec.defaultKeys, value.platform) : null;
  return {
    title: spec?.title ?? id,
    sentence: keyRowSentence(keys, defaultKeys, isChanged(value.overrides, id)),
    keys,
  };
}

export function KeyboardRow({ id }: { id: StaticCommandId }) {
  const shortcuts = useShortcuts();
  const { platform, bindings, overrides, apply, hint } = shortcuts;
  const [recording, setRecording] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [pending, setPending] = useState<Pending | null>(null);
  const spec = commandSpec(id);
  if (!spec) {
    return null;
  }
  const keys = hint(id);
  const changed = isChanged(overrides, id);
  const defaultKeys = spec.defaultKeys ? formatChord(spec.defaultKeys, platform) : null;
  const titleOf = (other: StaticCommandId) => `“${commandSpec(other)?.title ?? other}”`;

  const run = (plan: BindingPlan) => {
    setPending(null);
    apply(plan.change).then(
      () => setError(null),
      (cause: unknown) => setError(errorMessage(cause)),
    );
  };

  const onKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape") {
      setRecording(false);
      return;
    }
    const chord = chordFromEvent(event, platform);
    if (chord === null) {
      return;
    }
    setRecording(false);
    const problem = chordProblem(chord, platform);
    if (problem) {
      setError(problem);
      return;
    }
    setError(null);
    const plan = planBind(bindings, id, chord);
    if (plan.conflict) {
      setPending({
        plan,
        message: `${formatChord(chord, platform)} is already on ${titleOf(plan.conflict)}.`,
        confirm: "Move it here",
      });
      return;
    }
    run(plan);
  };

  const reset = () => {
    const plan = planReset(bindings, id);
    if (plan.conflict && defaultKeys) {
      setPending({
        plan,
        message: `The default ${defaultKeys} is now on ${titleOf(plan.conflict)}.`,
        confirm: "Take it back",
      });
      return;
    }
    run(plan);
  };

  const control = (
    <div className="key-controls">
      <button
        type="button"
        className={recording ? "key-record recording mono" : "key-record mono"}
        aria-label={recording ? `Press the new key for ${spec.title}` : `Record a key for ${spec.title}`}
        onClick={() => {
          setError(null);
          setPending(null);
          setRecording(true);
        }}
        onKeyDown={onKeyDown}
        onBlur={() => setRecording(false)}
      >
        {recording ? "Press keys…" : (keys ?? "No key")}
      </button>
      {keys && !recording && (
        <button type="button" className="btn ghost small" onClick={() => run(planClear(id))}>
          Clear
        </button>
      )}
      {changed && !recording && (
        <button type="button" className="btn ghost small" onClick={reset}>
          Reset
        </button>
      )}
    </div>
  );

  return (
    <SettingsRow title={spec.title} sentence={keyRowCopy(shortcuts, id).sentence} control={control} error={error}>
      {pending && (
        <div className="key-conflict" role="alert">
          <span>{pending.message}</span>
          <button type="button" className="btn secondary small" onClick={() => run(pending.plan)}>
            {pending.confirm}
          </button>
          <button type="button" className="btn ghost small" onClick={() => setPending(null)}>
            Cancel
          </button>
        </div>
      )}
    </SettingsRow>
  );
}

export function ResetAllKeysButton() {
  const { overrides, apply } = useShortcuts();
  const [error, setError] = useState<string | null>(null);
  return (
    <>
      {error && <span className="settings-error">{error}</span>}
      <button
        type="button"
        className="btn ghost small"
        disabled={overrides.length === 0}
        onClick={() => {
          apply(planResetAll(overrides).change).then(
            () => setError(null),
            (cause: unknown) => setError(errorMessage(cause)),
          );
        }}
      >
        Reset all
      </button>
    </>
  );
}

export function KeyboardSection() {
  const { loadError } = useShortcuts();
  return (
    <>
      {loadError && <div className="settings-error">Saved keys could not be read: {loadError}</div>}
      {commandSpecs.map((spec) => (
        <KeyboardRow key={spec.id} id={spec.id} />
      ))}
    </>
  );
}
