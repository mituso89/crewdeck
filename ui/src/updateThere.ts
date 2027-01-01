import type { UpdatedComputer } from "@contract";

export const updateThereNote =
  "crewdeck there downloads its newest version, closes and opens again. Crewmates there stop and go on after the restart.";

export const updatingThereNote = "crewdeck there is downloading and installing its update. This can take some minutes.";

export function commandThereIntro(name: string): string {
  return `Run this in a terminal on ${name}:`;
}

export const startAgainNote = "Then stop crewdeck there and start it again.";

export function updatedText(updated: Exclude<UpdatedComputer, { kind: "notUpdated" }>, name: string, isNew: boolean): string {
  const next = isNew ? "Press Add again in a minute." : "This computer connects to it again by itself.";
  return updated.kind === "restarts"
    ? `crewdeck on ${name} closed to install version ${updated.version} and opens again. ${next}`
    : `crewdeck on ${name} fits this one now. ${next}`;
}
