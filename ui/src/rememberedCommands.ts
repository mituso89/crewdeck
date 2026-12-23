import type { Project } from "@contract";

export const rememberedPower =
  "A remembered command also runs code the crewmate has just written, so it is as powerful as that code.";

export function rememberedCommandsUse(project: Project): string {
  if (project.crewAgent === "codex") {
    return "Codex always asks, so these are not used while Codex is this project's crew agent.";
  }
  if (project.crewAgent === "devin" && project.workerLocation === "cloud") {
    return "Cloud workers do not use these.";
  }
  return "Crewmates on this project run exactly these commands without a card. Anything else still asks.";
}
