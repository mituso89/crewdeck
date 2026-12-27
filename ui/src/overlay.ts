export type Overlay = "none" | "maximized" | "activity" | "tasks" | "board" | "record" | "schedules" | "moved";

export function toggleOverlay(current: Overlay, target: Exclude<Overlay, "none">): Overlay {
  return current === target ? "none" : target;
}

export function closeOverlay(current: Overlay, target: Exclude<Overlay, "none">): Overlay {
  return current === target ? "none" : current;
}

export function coversDeck(current: Overlay): boolean {
  return current === "board" || current === "record" || current === "schedules" || current === "moved";
}
