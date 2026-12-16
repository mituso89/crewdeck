import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import type { AnswerCard, Card, Snapshot, StoreChanged, SubmitText, Task } from "@contract";

export function snapshot(): Promise<Snapshot> {
  return invoke<Snapshot>("snapshot");
}

export function submitText(input: SubmitText): Promise<Task> {
  return invoke<Task>("submit_text", { input });
}

export function answerCard(input: AnswerCard): Promise<Card> {
  return invoke<Card>("answer_card", { input });
}

export function onStoreChanged(
  handler: (payload: StoreChanged) => void,
): Promise<() => void> {
  return listen<StoreChanged>("store-changed", (event) => handler(event.payload));
}
