import { SettingsRow } from "./SettingsControls";
import { restartNote, updateBlockNotes, updateStatus, updatesCopy } from "./settingsState";
import { useUpdates } from "./useUpdates";

export function UpdatesRow() {
  const { view, error, check, install } = useUpdates();
  const step = view?.step.kind;
  const busy = step === "checking" || step === "downloading" || step === "installing";
  const failure = view?.step.kind === "failed" ? view.step.message : null;

  return (
    <SettingsRow
      title={updatesCopy.title}
      sentence={updatesCopy.sentence}
      error={error ?? failure}
      control={
        view && !view.block ? (
          step === "available" ? (
            <button type="button" className="btn primary" onClick={install}>
              Update and restart
            </button>
          ) : (
            <button type="button" className="btn secondary" disabled={busy} onClick={check}>
              Check for updates
            </button>
          )
        ) : undefined
      }
    >
      <div role="status">
        {view && <div className="settings-status">{updateStatus(view)}</div>}
        {step === "available" && <div className="settings-status detail">{restartNote}</div>}
        {view?.block && <div className="settings-status detail">{updateBlockNotes[view.block]}</div>}
      </div>
    </SettingsRow>
  );
}
