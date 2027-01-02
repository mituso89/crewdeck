import type { ComputerView, CopyHolder, Missed, MissedKind, TakenOver, TakenOverProject } from "@contract";

import { seenText } from "./others";
import type { RowCopy, StatusChipView } from "./settingsState";

export type TakenOverCopy = Extract<ComputerView["copy"], { kind: "takenOver" }>;
export type PlainCopy = Exclude<ComputerView["copy"], TakenOverCopy>;

export const liveCopyCopy: RowCopy = {
  title: "Keep a live copy here",
  sentence:
    "Its tasks, cards, conversation, attached files and the commits of unfinished tasks. Keys, sign-ins, .env files and edits that are not committed stay there, except edits that crewdeck saved in a commit of its own when it discarded or moved a task.",
};

export const holdersCopy: RowCopy = {
  title: "Copies of this computer",
  sentence: "These computers keep a live copy of this crewdeck and can take over its work.",
};

export function copyStatus(copy: PlainCopy, now: number): string | null {
  switch (copy.kind) {
    case "off":
      return null;
    case "notYet":
      return "No whole copy yet";
    case "inSync":
      return "Copy in sync";
    case "from":
      return `Copy from ${seenText(copy.copiedAtMs, now)}`;
  }
}

export function copyProblem(copy: PlainCopy): string | null {
  return (copy.kind === "notYet" || copy.kind === "from") && copy.problem ? `The copy could not be updated: ${copy.problem}` : null;
}

export function leftOut(copy: PlainCopy): string[] {
  return copy.kind === "inSync" || copy.kind === "from" ? copy.leftOut : [];
}

export function stillRunsText(name: string): string {
  return `crewdeck still runs on ${name}, so its work cannot be taken over now.`;
}

export function takeOverText(name: string, copiedAtMs: number, now: number): string {
  return `The tasks, cards and conversation of ${name} open here, as they were at ${seenText(copiedAtMs, now)}, and the work goes on here. When ${name} hears of this, it stops. Keys and sign-ins do not come along.`;
}

export function takenOverChip({ working, notOpenedBecause }: TakenOverCopy): StatusChipView {
  if (notOpenedBecause) {
    return { label: "Not opened", tone: "hot" };
  }
  return working ? { label: "Works here now", tone: "accent" } : { label: "Needs a folder", tone: "hot" };
}

export function takenOverSentence(copy: TakenOverCopy, address: string, now: number): string {
  const { copiedAtMs, told, notToldBecause, notOpenedBecause } = copy;
  if (notOpenedBecause) {
    return notOpenedBecause;
  }
  const from = typeof copiedAtMs === "number" ? `Taken over from the copy of ${seenText(copiedAtMs, now)}.` : "Taken over from its copy.";
  if (!told) {
    const why = notToldBecause ? ` The last try failed: ${notToldBecause}` : "";
    return `${from} The old crewdeck at ${address} has not heard of this yet; crewdeck keeps trying to tell it.${why}`;
  }
  return `${from} ${address} knows and has stopped.`;
}

export function openTasksText({ openTasks }: TakenOverProject): string {
  if (openTasks === 0) {
    return "no unfinished tasks";
  }
  return openTasks === 1 ? "1 unfinished task" : `${openTasks} unfinished tasks`;
}

const missedWords: Record<MissedKind, string> = {
  commits: "Commits",
  card: "Card",
  message: "Message",
  task: "Task",
};

export interface MissedLine {
  key: string;
  label: string;
  text: string;
}

export function missedLines(missed: Missed[], now: number): MissedLine[] {
  return missed.map(({ atMs, kind, taskKey, text }, index) => ({
    key: `${index}-${atMs}`,
    label: [seenText(atMs, now), taskKey ?? missedWords[kind]].join(" "),
    text,
  }));
}

export function missedTitle({ missed, moreMissed }: TakenOver): string {
  const count = missed.length + moreMissed;
  return count === 1 ? "1 thing never reached the copy" : `${count} things never reached the copy`;
}

export function heldTitle(held: Missed[]): string {
  return held.length === 1 ? "1 message never arrived" : `${held.length} messages never arrived`;
}

export function heldText(address: string): string {
  return `When this copy was made, crewdeck at ${address} still kept what is listed here for another computer. Nothing sends it now. It can have arrived after the copy, so look at that computer before you write it again.`;
}

export function holderText({ heard, copiedAtMs }: CopyHolder, now: number): string {
  if (typeof copiedAtMs !== "number") {
    return heard ? "No whole copy yet" : "No whole copy yet, and not heard since crewdeck started here";
  }
  const from = `Copy from ${seenText(copiedAtMs, now)}`;
  return heard ? from : `${from}, not heard since crewdeck started here`;
}

export function forgetText(name: string): string {
  return `Do this only when ${name} is gone for good. If ${name} took over the work, both computers would push and merge.`;
}

export function stoppedText({ by, number, stopped, folder }: TakenOver, earlierWork?: string | null): string {
  const what = `${by} took over the work of this computer (take over ${number}).`;
  if (stopped) {
    const earlier = earlierWork ? ` ${earlierWork}.` : "";
    return `${what} crewdeck stopped here; start it again to begin with an empty crewdeck. What is here now is kept aside.${earlier}`;
  }
  return folder ? `${what} What was here is kept aside in ${folder}.` : what;
}
