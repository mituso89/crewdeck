import type { AppSwitch, SettingsView } from "@contract";

import { SettingsRow, SwitchControl } from "./SettingsControls";
import { UpdatesRow } from "./SettingsUpdates";
import { crewActionsCopy, notificationProblemNotes, notifyCardsCopy, stayAwakeCopy, stayAwakeInWslNote } from "./settingsState";

export function CrewActionsRow() {
  return (
    <SettingsRow
      key="crew-actions"
      title={crewActionsCopy.title}
      sentence={crewActionsCopy.sentence}
      control={<span className="setting-value">Ask first</span>}
    />
  );
}

export interface SwitchRowProps {
  view: Pick<SettingsView, "notifyCards" | "stayAwake" | "notificationProblem" | "insideWsl">;
  onSwitch: (name: AppSwitch, on: boolean) => void;
}

export function NotifyCardsRow({ view, onSwitch }: SwitchRowProps) {
  return (
    <SettingsRow
      title={notifyCardsCopy.title}
      sentence={notifyCardsCopy.sentence}
      control={
        <SwitchControl
          label={notifyCardsCopy.title}
          on={view.notifyCards}
          onChange={(on) => onSwitch("notifyCards", on)}
        />
      }
    >
      {view.notifyCards && view.notificationProblem && (
        <div className="settings-note">{notificationProblemNotes[view.notificationProblem]}</div>
      )}
    </SettingsRow>
  );
}

export function StayAwakeRow({ view, onSwitch }: SwitchRowProps) {
  return (
    <SettingsRow
      title={stayAwakeCopy.title}
      sentence={stayAwakeCopy.sentence}
      control={
        <SwitchControl label={stayAwakeCopy.title} on={view.stayAwake} onChange={(on) => onSwitch("stayAwake", on)} />
      }
    >
      {view.stayAwake && view.insideWsl && <div className="settings-note">{stayAwakeInWslNote}</div>}
    </SettingsRow>
  );
}

export function GeneralSection({ isHere, ...props }: SwitchRowProps & { isHere: boolean }) {
  return (
    <>
      <CrewActionsRow />
      <NotifyCardsRow {...props} />
      <StayAwakeRow {...props} />
      {isHere && <UpdatesRow />}
    </>
  );
}
