import type { AgentStatus, LeavingProject, OtherComputer, WaitingMessage } from "@contract";

import type { StatusChipView } from "./settingsState";

export const thisComputer = "This computer";

export function computerName(computers: OtherComputer[], id: string | null): string {
  return id === null ? thisComputer : (computers.find((computer) => computer.id === id)?.name ?? "Another computer");
}

export function placeInText(computers: OtherComputer[], id: string | null): string {
  return id === null ? "this computer" : computerName(computers, id);
}

function counted(count: number, one: string, more: string): string {
  return `${count} ${count === 1 ? one : more}`;
}

export const goesAlong =
  "Its settings, checks, remembered commands and directions go along. Directions for all projects, keys and sign-ins do not.";

export function staysBehind({ hooks, schedules }: LeavingProject, from: string): string {
  const parts = [
    ...(hooks > 0 ? [counted(hooks, "hook", "hooks")] : []),
    ...(schedules > 0 ? [counted(schedules, "schedule", "schedules")] : []),
  ];
  const history = `Its folder, finished tasks and shared links stay on ${from}.`;
  return parts.length === 0
    ? history
    : `${history} Its ${parts.join(" and ")} do not go along; make them again on the new computer.`;
}

export function openTasksText(count: number): string {
  return `This project still has ${counted(count, "open task", "open tasks")}. Finish, cancel or move them first.`;
}

export function signInChip(status: AgentStatus): StatusChipView {
  switch (status) {
    case "signedIn":
      return { label: "Signed in", tone: "accent" };
    case "needsSignIn":
      return { label: "Needs sign-in", tone: "hot" };
    case "notInstalled":
      return { label: "Not installed", tone: "muted" };
    case "checkFailed":
      return { label: "Check failed", tone: "hot" };
    case "unknown":
      return { label: "Not known", tone: "muted" };
  }
}

export function onItsOwnScreenText(name: string): string {
  return `Do this on the screen of ${name} itself, not through SSH: Claude keeps its sign-in in the macOS keychain, which an SSH session usually cannot open. Run there:`;
}

export function waitingTitle(waiting: WaitingMessage[], computers: OtherComputer[]): string {
  const stopped = waiting.filter(({ problem }) => problem).length;
  if (stopped === waiting.length) {
    return `${counted(stopped, "message", "messages")} could not be delivered`;
  }
  const names = new Set(
    waiting.filter(({ problem }) => !problem).map(({ computerId }) => computerName(computers, computerId)),
  );
  const rest = waiting.length - stopped;
  const text = `${counted(rest, "message waits", "messages wait")} for ${[...names].join(", ")}`;
  return stopped === 0 ? text : `${text}, ${stopped} not delivered`;
}

export function waitsText(name: string): string {
  return `Your message waits here. It is sent as soon as ${name} can take it.`;
}

export const stillSending = "Not sent yet: the message before it is still being sent. Try again when it is done.";

export function sendingText(name: string): string {
  return `Sending to ${name}...`;
}

export function laterProblemText(what: string, problem: string): string {
  return `There was a problem while ${what}: ${problem}`;
}

export function waitingNote({ problem, mayHaveArrived }: WaitingMessage, name: string): string | null {
  if (problem) {
    return `Not delivered: ${problem}`;
  }
  return mayHaveArrived
    ? `No answer came when this was sent, so it may have arrived already. It is not delivered twice, but Cancel cannot take it back from ${name}.`
    : null;
}
