import { createContext } from "react";

import type { Conversation, OtherComputer, OtherConversation, Project, Snapshot, TaskEvent, TaskRecord } from "@contract";

import { clockTime, shortDate } from "./thread";

const ACTIVITY_SHOWN = 50;

export interface Others {
  list: OtherComputer[];
  of: (id: string) => OtherComputer | null;
  ofEvent: (event: TaskEvent) => OtherComputer | null;
}

export const noOthers: Others = { list: [], of: () => null, ofEvent: () => null };

export const OthersContext = createContext<Others>(noOthers);

export interface Everything {
  snap: Snapshot;
  others: Others;
}

function latest(exchanges: Snapshot["exchange"][]): Snapshot["exchange"] {
  return exchanges.reduce((newest, next) => {
    if (!next) {
      return newest;
    }
    return !newest || next.sentAtMs > newest.sentAtMs ? next : newest;
  }, null);
}

export function withOthers(here: Snapshot, list: OtherComputer[], answered: ReadonlySet<string>): Everything {
  if (list.length === 0) {
    return { snap: here, others: noOthers };
  }
  const places = new Map<string, OtherComputer | null>();
  const events = new Map<TaskEvent, OtherComputer>();
  for (const { id } of [...here.projects, ...here.tasks, ...here.openCards]) {
    places.set(id, null);
  }
  const parts = [here];
  for (const computer of list) {
    const isOwn = (id: string) => places.get(id) === computer;
    const claim = (id: string) => {
      if (places.has(id)) {
        return false;
      }
      places.set(id, computer);
      return true;
    };
    const { snapshot } = computer;
    const projects = snapshot.projects.filter((project) => claim(project.id));
    const tasks = snapshot.tasks.filter((task) => isOwn(task.projectId) && claim(task.id));
    const ownTask = (id: string) => isOwn(id);
    const openCards = snapshot.openCards.filter(
      (card) =>
        ownTask(card.taskId) && (card.together ?? []).every(ownTask) && !answered.has(card.id) && claim(card.id),
    );
    const activity = snapshot.activity.filter((event) => !event.taskId || ownTask(event.taskId));
    for (const event of activity) {
      events.set(event, computer);
    }
    const exchange = snapshot.exchange && isOwn(snapshot.exchange.projectId) ? snapshot.exchange : null;
    const taskKeys = snapshot.taskKeys.filter((entry) => ownTask(entry.taskId));
    parts.push({ ...snapshot, projects, tasks, taskKeys, openCards, activity, exchange });
  }
  const cards = parts.flatMap((part) => part.openCards);
  const byAge = (a: { createdAtMs: number }, b: { createdAtMs: number }) => a.createdAtMs - b.createdAtMs;
  const snap: Snapshot = {
    lastSeq: here.lastSeq,
    projects: parts.flatMap((part) => part.projects),
    tasks: parts.flatMap((part) => part.tasks),
    taskKeys: parts.flatMap((part) => part.taskKeys),
    openCards: [
      ...cards.filter((card) => card.shape.kind !== "note").sort(byAge),
      ...cards.filter((card) => card.shape.kind === "note").sort(byAge),
    ],
    activity: parts
      .flatMap((part) => part.activity)
      .sort((a, b) => a.atMs - b.atMs)
      .slice(-ACTIVITY_SHOWN),
    exchange: latest(parts.map((part) => part.exchange)),
  };
  return {
    snap,
    others: {
      list,
      of: (id) => places.get(id) ?? null,
      ofEvent: (event) => events.get(event) ?? null,
    },
  };
}

export interface PlacedProject {
  project: Project;
  computerId: string | null;
  notice: string;
  movedId: string | null;
}

export function withPlaced(listed: Everything, placed: PlacedProject[]): Everything {
  const { snap, others } = listed;
  const places = new Map<string, OtherComputer | null>();
  const projects = placed.flatMap(({ project, computerId }) => {
    const computer = others.list.find(({ id }) => id === computerId) ?? null;
    if (snap.projects.some(({ id }) => id === project.id) || computerId !== (computer?.id ?? null)) {
      return [];
    }
    places.set(project.id, computer);
    return [project];
  });
  if (projects.length === 0) {
    return listed;
  }
  return {
    snap: { ...snap, projects: [...snap.projects, ...projects] },
    others: { ...others, of: (id) => places.get(id) ?? others.of(id) },
  };
}

export function withOtherConversations(here: Conversation, list: OtherConversation[], others: Others): Conversation {
  const messageIds = new Set(here.messages.map((message) => message.messageId));
  const cardIds = new Set(here.cards.map((card) => card.id));
  const isNew = (ids: Set<string>, id: string) => !ids.has(id) && ids.add(id) !== undefined;
  const own = (id: string, computerId: string) => others.of(id)?.id === computerId;
  return {
    messages: [
      ...here.messages,
      ...list.flatMap(({ computerId, conversation }) =>
        conversation.messages.filter(
          (message) => own(message.projectId, computerId) && isNew(messageIds, message.messageId),
        ),
      ),
    ],
    cards: [
      ...here.cards,
      ...list.flatMap(({ computerId, conversation }) =>
        conversation.cards.filter((card) => own(card.taskId, computerId) && isNew(cardIds, card.id)),
      ),
    ],
  };
}

export function isRecordOf({ task }: TaskRecord, taskId: string, others: Others): boolean {
  const computer = others.of(taskId);
  return task.id === taskId && (computer === null || others.of(task.projectId)?.id === computer.id);
}

export function seenText(seenAtMs: number, now: number): string {
  const clock = clockTime(seenAtMs);
  return shortDate(seenAtMs) === shortDate(now) ? clock : `${shortDate(seenAtMs)} ${clock}`;
}

export function outOfReachText({ name, seenAtMs }: OtherComputer, now: number): string {
  return `${name} is out of reach. This is what it showed at ${seenText(seenAtMs, now)}; nothing can be changed there now.`;
}

export function keyWithComputer(key: string, computer: OtherComputer | null): string {
  return computer === null ? key : `${key} on ${computer.name}`;
}
