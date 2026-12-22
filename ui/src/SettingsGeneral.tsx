import type { AppSwitch, SettingsView } from "@contract";

import { SettingsRow, SwitchControl } from "./SettingsControls";
import { crewActionsCopy, notificationsUnavailableNote, notifyCardsCopy, stayAwakeCopy } from "./settingsState";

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
  view: Pick<SettingsView, "notifyCards" | "stayAwake" | "notificationsUnavailable">;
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
      {view.notifyCards && view.notificationsUnavailable && (
        <div className="settings-note">{notificationsUnavailableNote}</div>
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
    />
  );
}

export function GeneralSection(props: SwitchRowProps) {
  return (
    <>
      <CrewActionsRow />
      <NotifyCardsRow {...props} />
      <StayAwakeRow {...props} />
    </>
  );
}
