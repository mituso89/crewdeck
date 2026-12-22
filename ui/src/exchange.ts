import type { Exchange } from "@contract";

export interface Receipt {
  text: string;
  error: boolean;
  atMs: number;
}

export type AboveInput =
  | { kind: "exchange"; text: string; reply: string | null }
  | { kind: "receipt"; text: string; error: boolean }
  | { kind: "status" };

export const EXCHANGE_FADE_MS = 30 * 60_000;

export function aboveInput(
  exchange: Exchange | null,
  receipt: Receipt | null,
  now: number,
  decisionOpen = false,
): AboveInput {
  const handledAtMs = exchange?.handledAtMs ?? null;
  const faded = handledAtMs !== null && now - handledAtMs > EXCHANGE_FADE_MS;
  const visible = exchange && !faded ? exchange : null;
  if (receipt && (!visible || receipt.atMs > (visible.handledAtMs ?? visible.sentAtMs))) {
    return { kind: "receipt", text: receipt.text, error: receipt.error };
  }
  if (visible && decisionOpen && handledAtMs !== null) {
    return { kind: "status" };
  }
  if (visible) {
    return { kind: "exchange", text: visible.text, reply: visible.reply ?? null };
  }
  return { kind: "status" };
}
