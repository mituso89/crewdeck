import type { MovePlace, MovePreview, OtherComputer, TaskRecord } from "@contract";

export type MoveDestination = { kind: "github" } | { kind: "computer"; id: string | null; name: string };

export interface ReadyMove {
  kind: "ready";
  preview: MovePreview;
  places: MovePlace[] | null;
}

export type LookedMove = ReadyMove | { kind: "arrived"; where: string; key: string | null };

export const THIS_COMPUTER = "this computer";

export function unfinishedMove({ events }: TaskRecord): MoveDestination | null {
  const last = events.filter(({ kind }) => ["moveStarted", "moveStopped", "movedAway"].includes(kind.type)).at(-1)?.kind;
  if (last?.type !== "moveStarted") {
    return null;
  }
  const { to } = last.start;
  if (!to) {
    return { kind: "github" };
  }
  return { kind: "computer", id: to.computerId ?? null, name: to.name };
}

export interface MoveChoice {
  id: string | null;
  name: string;
  awaySinceMs: number | null;
}

export function moveChoices(list: OtherComputer[], from: OtherComputer | null): MoveChoice[] {
  const others = list
    .filter(({ id, takenOver }) => id !== from?.id && !takenOver)
    .map(({ id, name, reachable, seenAtMs }) => ({ id, name, awaySinceMs: reachable ? null : seenAtMs }));
  return from === null ? others : [{ id: null, name: THIS_COMPUTER, awaySinceMs: null }, ...others];
}

export function fittingPlaces(places: MovePlace[]): MovePlace[] {
  return places.filter((place) => !place.problem);
}

export function destinationName(destination: MoveDestination, looked: LookedMove | null): string {
  if (destination.kind === "github") {
    return "GitHub";
  }
  return destination.id === null && looked?.kind === "ready" ? THIS_COMPUTER : destination.name;
}
