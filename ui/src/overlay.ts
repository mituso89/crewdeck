export type Overlay = "none" | "maximized" | "activity" | "tasks" | "board";

export function toggleOverlay(current: Overlay, target: Exclude<Overlay, "none">): Overlay {
  return current === target ? "none" : target;
}

export function closeOverlay(current: Overlay, target: Exclude<Overlay, "none">): Overlay {
  return current === target ? "none" : current;
}
