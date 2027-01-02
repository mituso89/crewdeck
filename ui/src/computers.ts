import type { AboutComputer, AgentStatus, ComputerTool, ComputerView } from "@contract";

import { agentTitle, type RowCopy, type SettingRowSpec, type StatusChipView } from "./settingsState";

export const letComputersInCopy = {
  title: "Let my other computers in",
  sentence:
    "Anyone who can sign in to this computer over SSH as you can then use this crewdeck from there: send messages, answer cards and change settings.",
};

const letComputersInNote =
  "crewdeck opens nothing to the network. While this is on, crewdeck-cli on this computer can also control this app. Programs that the assistant or a crewmate started are refused, as far as crewdeck can see.";

export function letComputersInNoteFor(isOn: boolean, offReason: string | null): string {
  if (offReason === null) {
    return letComputersInNote;
  }
  return isOn
    ? "Remote access is off, so no other computer is let in now. You can turn this off, but not on again until remote access is allowed."
    : `This cannot be turned on: ${offReason}.`;
}

export const remoteAccessOffCopy: RowCopy = {
  title: "Remote access is off",
  sentence:
    "crewdeck on this computer connects to no other computer and lets none in. It moves no task to or from one, updates no live copy and takes over no work.",
};

export function removeComputerText({ connection, copy }: ComputerView): string {
  const text =
    "This closes the connection, takes the computer out of this list and deletes what it last showed here, the messages that still wait for it and its live copy. The tasks, projects and settings there stay as they are.";
  return copy.kind === "off" || connection.kind === "connected"
    ? text
    : `${text} It cannot be told now that this copy is gone. So after its next start nothing leaves it until you press Forget this copy there, under Settings > Computers, or run crewdeck-cli copies forget there.`;
}

export const computersIntro =
  "Your other computers that run crewdeck. crewdeck reaches them with this computer's own ssh program, so the names, keys and hops of your SSH settings work as they do in a terminal. It never asks for a password, and it never accepts a host key for you.";

export const addComputerCopy: RowCopy = {
  title: "Add a computer",
  sentence: "The address you use with ssh, such as mac-mini or me@192.168.1.20. crewdeck must be running there, with Let my other computers in turned on.",
};

export function computerChip({ connection }: ComputerView): StatusChipView {
  switch (connection.kind) {
    case "connecting":
      return { label: "Connecting...", tone: "muted" };
    case "connected":
      return { label: "Connected", tone: "accent" };
    case "notConnected":
      return { label: "Not connected", tone: "hot" };
  }
}

export function diskText(bytes: number): string {
  const gigabytes = bytes / 1e9;
  if (gigabytes >= 10) {
    return `${Math.floor(gigabytes)} GB`;
  }
  return gigabytes >= 1 ? `${(Math.floor(bytes / 1e8) / 10).toFixed(1)} GB` : `${Math.floor(bytes / 1e6)} MB`;
}

export function computerSentence({ connection, name, address }: ComputerView): string {
  switch (connection.kind) {
    case "connecting":
      return name === address ? "crewdeck is connecting." : `crewdeck is connecting to ${address}.`;
    case "connected": {
      const { version, freeDiskBytes } = connection.about;
      const disk = typeof freeDiskBytes === "number" ? `${diskText(freeDiskBytes)} of disk space free` : "free disk space unknown";
      return `crewdeck ${version}, ${disk}`;
    }
    case "notConnected":
      return connection.tryingAgain
        ? `${connection.problem.message} crewdeck keeps trying.`
        : connection.problem.message;
  }
}

function agentWords(status: AgentStatus): string {
  switch (status) {
    case "signedIn":
      return "signed in";
    case "needsSignIn":
      return "not signed in";
    case "notInstalled":
      return "not installed";
    case "checkFailed":
    case "unknown":
      return "installed, sign-in not known";
  }
}

export function agentsText({ agents }: AboutComputer): string {
  return agents.map(({ agent, status }) => `${agentTitle(agent)}: ${agentWords(status)}`).join(" - ");
}

const toolWords: Record<ComputerTool, string> = {
  git: "git, which every project needs",
  gh: "gh, which GitHub pull requests need",
};

export function missingText({ agents, missing }: AboutComputer): string | null {
  const parts = missing.map((tool) => toolWords[tool]);
  if (!agents.some(({ status }) => status !== "notInstalled")) {
    parts.unshift("an agent, such as Devin or Claude");
  }
  return parts.length === 0 ? null : `Missing there: ${parts.join("; ")}.`;
}

export function publicHostText(host: string): string {
  return `The address ${host} looks public. Do not open SSH to the internet for crewdeck; use a private network, such as Tailscale, instead.`;
}

const suggestionsShown = 8;

export function matchingNames(names: string[], typed: string): string[] {
  const needle = typed.trim().toLowerCase();
  return names
    .filter((name) => name.toLowerCase().includes(needle) && name !== typed.trim())
    .slice(0, suggestionsShown);
}

export function computerRowSpecs(computers: ComputerView[], offReason: string | null): SettingRowSpec[] {
  const keywords = ["computer", "ssh", "remote", "connect", "tailscale", "disk space", "copy", "take over", "backup"];
  const notice: SettingRowSpec = {
    id: "remote-access-off",
    section: "computers",
    ...remoteAccessOffCopy,
    keywords: [...keywords, addComputerCopy.title, offReason ?? ""],
  };
  const addForm: SettingRowSpec = { id: "add-computer", section: "computers", ...addComputerCopy, keywords };
  return [
    ...(offReason === null ? [] : [notice]),
    {
      id: "let-computers-in",
      section: "computers",
      ...letComputersInCopy,
      keywords: ["ssh", "remote", "network", "laptop", "door", "cli"],
    },
    ...computers.map((computer) => ({
      id: `computer-${computer.id}`,
      section: "computers" as const,
      title: computer.name,
      sentence: computerSentence(computer),
      keywords,
    })),
    ...(offReason === null ? [addForm] : []),
  ];
}
