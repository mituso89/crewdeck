import { SettingsRow } from "./SettingsControls";
import { remoteAccessOffCopy } from "./computers";

export function RemoteAccessOff({ reason }: { reason: string }) {
  return (
    <SettingsRow title={remoteAccessOffCopy.title} sentence={remoteAccessOffCopy.sentence}>
      <div className="agent-warning" role="status">
        {reason.charAt(0).toUpperCase() + reason.slice(1)}.
      </div>
    </SettingsRow>
  );
}
