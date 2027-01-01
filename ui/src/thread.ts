import type { Attachment, Card, Conversation } from "@contract";

export type ThreadEntry =
  | { type: "said"; key: string; atMs: number; from: string; text: string; attachments?: Attachment[] }
  | { type: "replied"; key: string; atMs: number; from: string; text: string }
  | { type: "card"; key: string; atMs: number; card: Card }
  | { type: "answered"; key: string; atMs: number; from: string; text: string };

export type ThreadItem =
  | ThreadEntry
  | { type: "day"; key: string; label: string }
  | { type: "time"; key: string; label: string };

export const TIME_GAP_MS = 5 * 60_000;

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

function dayStart(ms: number): number {
  const date = new Date(ms);
  return new Date(date.getFullYear(), date.getMonth(), date.getDate()).getTime();
}

function sameDay(a: number, b: number): boolean {
  return dayStart(a) === dayStart(b);
}

export function clockTime(ms: number): string {
  const date = new Date(ms);
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
}

export function shortDate(ms: number): string {
  const date = new Date(ms);
  return `${date.getDate()} ${MONTHS[date.getMonth()]}`;
}

export function rowTime(ms: number, now: number): string {
  return sameDay(ms, now) ? clockTime(ms) : shortDate(ms);
}

export function dayLabel(ms: number, now: number): string {
  if (sameDay(ms, now)) {
    return "Today";
  }
  const yesterday = new Date(dayStart(now));
  yesterday.setDate(yesterday.getDate() - 1);
  if (sameDay(ms, yesterday.getTime())) {
    return "Yesterday";
  }
  return `${WEEKDAYS[new Date(ms).getDay()]} ${shortDate(ms)}`;
}

export function answerText(card: Card): string | null {
  if (card.resolvedAtMs === null || card.resolvedAtMs === undefined) {
    return null;
  }
  if (card.shape.kind === "note") {
    return "Acknowledged";
  }
  const answer = card.shape.answer;
  if (!answer) {
    return null;
  }
  const label = card.shape.options.find((option) => option.id === answer)?.label ?? answer;
  return `Chose "${label}"`;
}

export function threadEntries(conversation: Conversation): ThreadEntry[] {
  const entries: ThreadEntry[] = [];
  for (const message of conversation.messages) {
    entries.push({
      type: "said",
      key: `said-${message.messageId}`,
      atMs: message.sentAtMs,
      from: message.projectId,
      text: message.text,
      ...(message.attachments && { attachments: message.attachments }),
    });
    if (message.reply && message.handledAtMs !== null && message.handledAtMs !== undefined) {
      entries.push({
        type: "replied",
        key: `replied-${message.messageId}`,
        atMs: message.handledAtMs,
        from: message.projectId,
        text: message.reply,
      });
    }
  }
  for (const card of conversation.cards) {
    entries.push({ type: "card", key: `card-${card.id}`, atMs: card.createdAtMs, card });
    const answered = answerText(card);
    if (answered !== null && card.resolvedAtMs !== null && card.resolvedAtMs !== undefined) {
      entries.push({ type: "answered", key: `answered-${card.id}`, atMs: card.resolvedAtMs, from: card.taskId, text: answered });
    }
  }
  return entries
    .map((entry, at) => ({ entry, at }))
    .sort((a, b) => a.entry.atMs - b.entry.atMs || a.at - b.at)
    .map(({ entry }) => entry);
}

export function threadItems(conversation: Conversation, now: number): ThreadItem[] {
  const items: ThreadItem[] = [];
  let previous: number | null = null;
  for (const entry of threadEntries(conversation)) {
    const newDay = previous === null || !sameDay(previous, entry.atMs);
    if (newDay) {
      items.push({ type: "day", key: `day-${entry.key}`, label: dayLabel(entry.atMs, now) });
    }
    if (newDay || entry.atMs - (previous ?? entry.atMs) >= TIME_GAP_MS) {
      items.push({ type: "time", key: `time-${entry.key}`, label: clockTime(entry.atMs) });
    }
    items.push(entry);
    previous = entry.atMs;
  }
  return items;
}
