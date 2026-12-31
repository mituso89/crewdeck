import type { AppSwitch, SettingsView } from "@contract";

import { letComputersInCopy, letComputersInNote } from "./computers";
import { SettingsRow, SwitchControl } from "./SettingsControls";

interface ComputersProps {
  view: Pick<SettingsView, "letComputersIn">;
  onSwitch: (name: AppSwitch, on: boolean) => void;
}

export function LetComputersInRow({ view, onSwitch }: ComputersProps) {
  return (
    <SettingsRow
      title={letComputersInCopy.title}
      sentence={letComputersInCopy.sentence}
      control={
        <SwitchControl
          label={letComputersInCopy.title}
          on={view.letComputersIn}
          onChange={(on) => onSwitch("letComputersIn", on)}
        />
      }
    >
      <div className="settings-status detail">{letComputersInNote}</div>
    </SettingsRow>
  );
}

export function ComputersSection(props: ComputersProps) {
  return <LetComputersInRow {...props} />;
}
