import type { OtherComputer } from "@contract";

import { outOfReachText } from "./others";
import { SettingsSelect } from "./SettingsControls";

const HERE = "";

interface SettingsPlaceProps {
  computers: OtherComputer[];
  computer: OtherComputer | null;
  onChoose: (computerId: string | null) => void;
}

export function SettingsPlace({ computers, computer, onChoose }: SettingsPlaceProps) {
  if (computers.length === 0) {
    return null;
  }
  return (
    <div className="settings-place">
      <span className="settings-place-label">Settings of</span>
      <SettingsSelect
        value={computer?.id ?? HERE}
        ariaLabel="Settings of"
        onChange={(value) => onChoose(value === HERE ? null : value)}
      >
        <option value={HERE}>This computer</option>
        {computers.map(({ id, name }) => (
          <option key={id} value={id}>
            {name}
          </option>
        ))}
      </SettingsSelect>
    </div>
  );
}

interface PlaceNoteProps {
  computer: OtherComputer;
  isLoaded: boolean;
  now: number;
}

export function SettingsPlaceNote({ computer, isLoaded, now }: PlaceNoteProps) {
  if (computer.reachable) {
    return (
      <p className="settings-intro">
        These settings belong to crewdeck on {computer.name}, so &ldquo;this computer&rdquo; here means {computer.name}.
        Run the commands you copy here there too.
      </p>
    );
  }
  return (
    <div className="out-of-reach" role="status">
      {isLoaded
        ? outOfReachText(computer, now)
        : `${computer.name} is out of reach. Its settings can be shown when it is connected again.`}
    </div>
  );
}
