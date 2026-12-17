import { SettingsRow } from "./SettingsControls";
import { crewActionsCopy } from "./settingsState";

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

export function GeneralSection() {
  return <CrewActionsRow />;
}
