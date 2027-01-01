import type { Exchange } from "@contract";

import { sentLine } from "./attachments";

export interface Receipt {
  text: string;
  error: boolean;
  atMs: number;
  untilSent?: boolean;
}

export type AboveInput =
  | { kind: "exchange"; projectId: string; text: string; reply: string | null }
  | { kind: "receipt"; text: string; error: boolean }
  | { kind: "status" };

export const EXCHANGE_FADE_MS = 30 * 60_000;

export function aboveInput(
  exchange: Exchange | null,
  receipt: Receipt | null,
  now: number,
): AboveInput {
  const handledAtMs = exchange?.handledAtMs ?? null;
  const faded = handledAtMs !== null && now - handledAtMs > EXCHANGE_FADE_MS;
  const visible = exchange && !faded ? exchange : null;
  if (receipt && (!visible || receipt.atMs > (visible.handledAtMs ?? visible.sentAtMs))) {
    return { kind: "receipt", text: receipt.text, error: receipt.error };
  }
  if (visible) {
    const text = sentLine(visible.text, (visible.attachments ?? []).map((attachment) => attachment.name));
    return { kind: "exchange", projectId: visible.projectId, text, reply: visible.reply ?? null };
  }
  return { kind: "status" };
}
