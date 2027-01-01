import { SettingsRow } from "./SettingsControls";

const remoteAccessOffCopy = {
  title: "Remote access is off",
  sentence:
    "crewdeck on this computer connects to no other computer, lets none in, and moves no task to or from one.",
};

export function RemoteAccessOff({ problem }: { problem: string }) {
  return (
    <SettingsRow title={remoteAccessOffCopy.title} sentence={remoteAccessOffCopy.sentence}>
      <div className="agent-warning" role="status">
        {problem.charAt(0).toUpperCase() + problem.slice(1)}.
      </div>
    </SettingsRow>
  );
}
