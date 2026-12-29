import type { AddHook, Hook, HookEvent, HookKind, HookRun, Project } from "@contract";

import { dateTime } from "./record";
import type { RowCopy, SettingRowSpec } from "./settingsState";

export const hooksIntro =
  "Hooks tell your own tools what happens here, and can bring text in when a task starts. A message holds only short facts: the project, the task, titles and a link, never code, card text or folder paths. Agents write the titles, so a title can still hold private words. Only you can add a hook, here or with crewdeck-cli.";

export const addHookCopy: RowCopy = {
  title: "Add a hook",
  sentence: "Send a message to a web address, or run a program of yours on this computer.",
};

export const hookKinds: { value: HookKind; label: string; help: string }[] = [
  {
    value: "webhook",
    label: "Webhook, signed JSON",
    help: "For your own service. crewdeck signs each message, and shows you the signing key once after you add the hook.",
  },
  {
    value: "slack",
    label: "Slack message",
    help: "Paste the address of a Slack incoming webhook. Anyone who has it can post, so crewdeck keeps it in this computer's key store.",
  },
  {
    value: "teams",
    label: "Teams message",
    help: "Paste the address from the Teams workflow that posts to a channel when a webhook request comes in. crewdeck keeps it in this computer's key store.",
  },
  {
    value: "script",
    label: "Script",
    help: "Your program gets the message as JSON on standard input, and has 60 seconds. Keep it outside your project folders, so that no crewmate can change it.",
  },
  {
    value: "beforeStart",
    label: "Before-start script",
    help: "Runs once when a new task gets its first crewmate, and has 60 seconds. What it prints goes to the crewmate as an attached text file, for example the text of a ticket. For a cloud worker, that text also goes to Devin's cloud.",
  },
];

export const hookEvents: { value: HookEvent; label: string }[] = [
  { value: "task.started", label: "A crewmate starts" },
  { value: "card.waiting", label: "A card needs you" },
  { value: "pull_request.opened", label: "A pull request opens" },
  { value: "check.failed", label: "A required or pull request check fails" },
  { value: "task.finished", label: "A task finishes" },
  { value: "crewmate.stopped", label: "A crewmate stops" },
];

export function runsProgram(kind: HookKind): boolean {
  return kind === "script" || kind === "beforeStart";
}

export function eventLabel(event: HookEvent): string {
  return hookEvents.find((known) => known.value === event)?.label ?? event;
}

export function hookSentence(hook: Hook, projects: Project[]): string {
  const kind = hookKinds.find((known) => known.value === hook.kind)?.label ?? hook.kind;
  const scope = hook.projectId
    ? (projects.find((project) => project.id === hook.projectId)?.name ?? "One project")
    : "All projects";
  return [kind, scope, ...hook.events.map(eventLabel)].join(" · ");
}

export function pausedNote(reason: string): string {
  return `Paused, because ${reason}. Fix the cause, then turn it on again.`;
}

export function runWords(run: HookRun, kind: HookKind): string {
  const what = kind === "beforeStart" ? run.task : `${run.task}, ${eventLabel(run.event).toLowerCase()}`;
  const tries = run.tries > 1 ? ` after ${run.tries} tries` : "";
  const reason = run.detail ? `: ${run.detail}` : "";
  if (run.succeeded === true) {
    return `${what}. ${runsProgram(kind) ? "Ran" : "Sent"} ${dateTime(run.endedAtMs ?? run.createdAtMs)}${tries}`;
  }
  if (run.succeeded === false) {
    return `${what}. Failed ${dateTime(run.endedAtMs ?? run.createdAtMs)}${tries}${reason}`;
  }
  if (run.tries > 0 && run.nextTryAtMs) {
    return `${what}. Tries again ${dateTime(run.nextTryAtMs)}${reason}`;
  }
  return `${what}. ${runsProgram(kind) ? "Running" : "Sending"} now`;
}

export interface HookDraft {
  kind: HookKind;
  name: string;
  projectId: string | null;
  events: HookEvent[];
  address: string;
  program: string;
  options: string;
}

export const emptyHookDraft: HookDraft = {
  kind: "webhook",
  name: "",
  projectId: null,
  events: ["card.waiting"],
  address: "",
  program: "",
  options: "",
};

export function draftIsReady(draft: HookDraft): boolean {
  const target = runsProgram(draft.kind) ? draft.program : draft.address;
  const chosen = draft.kind === "beforeStart" || draft.events.length > 0;
  return Boolean(draft.name.trim() && target.trim() && chosen);
}

export function hookInput(draft: HookDraft): AddHook {
  const { kind, name, projectId } = draft;
  const events = kind === "beforeStart" ? [] : draft.events;
  if (!runsProgram(kind)) {
    return { kind, name, projectId, events, address: draft.address, command: null };
  }
  const options = draft.options.split("\n").filter((option) => option.trim());
  return { kind, name, projectId, events, address: null, command: [draft.program.trim(), ...options] };
}

export function hookRowSpecs(hooks: Hook[], projects: Project[]): SettingRowSpec[] {
  return [
    ...hooks.map((hook) => ({
      id: `hook-${hook.id}`,
      section: "hooks" as const,
      title: hook.name,
      sentence: hookSentence(hook, projects),
      keywords: ["hook", ...(hook.command ?? [])],
    })),
    {
      id: "add-hook",
      section: "hooks",
      ...addHookCopy,
      keywords: ["hooks", "webhook", "slack", "teams", "script", "ticket", "message", "notify"],
    },
  ];
}
