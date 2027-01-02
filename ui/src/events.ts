import type { TaskEvent } from "@contract";

import { requestWords } from "./codeHosts";

export function formatAge(ageMs: number): string {
  const minutes = Math.floor(ageMs / 60_000);
  if (minutes < 1) {
    return "now";
  }
  if (minutes < 60) {
    return `${minutes}m`;
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return `${hours}h`;
  }
  return `${Math.floor(hours / 24)}d`;
}

const HELD_BACK = "its crewmate works in the cloud";

export function isHeldBack({ kind }: TaskEvent): boolean {
  return kind.type === "stateChanged" && kind.to === "waiting" && (kind.reason?.startsWith(HELD_BACK) ?? false);
}

export function eventWords(event: TaskEvent): string {
  const kind = event.kind;
  switch (kind.type) {
    case "created":
      return "Created";
    case "stateChanged":
      switch (kind.to) {
        case "running":
          return kind.from === "queued" ? "Started" : "Resumed";
        case "queued":
          return "Queued";
        case "waiting":
          return isHeldBack(event) ? `Waiting: ${kind.reason}` : "Waiting on you";
        case "done":
          return "Done";
        case "failed":
          return "Failed";
        case "cancelled":
          return "Cancelled";
        default:
          return "Changed";
      }
    case "cardEmitted":
      return "Sent a card";
    case "decisionAnswered":
      return `You chose "${kind.label}"`;
    case "noteAcknowledged":
      return "You acknowledged it";
    case "decisionExpired":
      return "Card expired";
    case "cardShared":
      return "You shared a card as a link";
    case "cardLinkRemoved":
      return "You removed the link of a card";
    case "pullRequestOpened":
      return `${requestWords(kind.url).request} opened`;
    case "pullRequestMergeCardPosted":
      return "Merge question sent";
    case "pullRequestMergeSent":
      return `Merge sent to ${requestWords(kind.url).host}`;
    case "pullRequestMerged":
      return "Merged";
    case "pullRequestMergeAccepted":
      return "Merge accepted";
    case "pullRequestMergeRefused":
      return "Merge refused";
    case "pullRequestMergeDropped":
      return "Merge dropped";
    case "onSecondTarget":
      return `Second target: ${eventWords({ ...event, kind: kind.step })}`;
    case "ticketLinked":
      return `Own ticket: ${kind.ticket}`;
    case "ticketWriteEnded":
      return ticketWords(kind);
    case "untestedWorkCardPosted":
      return "Asked how to go on without a test";
    case "localMergeCardPosted":
      return "Merge question sent";
    case "localMerged":
      return "Merged";
    case "localMergeRefused":
      return kind.action === "discard" ? "Discard refused" : "Merge refused";
    case "localDiscarded":
      return "Discarded";
    case "startedAgain":
      return "Started from the saved work of a discarded task";
    case "moveStarted":
      return `Getting ready to move to ${kind.start.to?.name ?? "another computer"}`;
    case "moveStopped":
      return `Not moved: ${kind.reason}`;
    case "movedAway":
      return kind.computer ? `Moved away to ${kind.computer}` : `Moved away through ${kind.repo}`;
    case "movedHere":
      return `Moved here from another computer, where it was ${kind.moved.key}`;
    case "sessionRecorded":
      return "Crewmate joined";
    case "agentSelfApprovalConfigured":
      return "this project configures the agent to approve some tools by itself";
    case "startTextAdded":
      return `Text from ${kind.hook} added`;
    case "startTextMissing":
      return `Started without the text from ${kind.hook}: ${kind.reason}`;
    case "rememberedCommandAllowed":
      return `Allowed without a card: ${kind.command}`;
    case "sessionResumed":
      return "Crewmate resumed";
    case "assistantSessionStartedFresh":
      return "Assistant started a fresh session";
    case "sessionSettingsChanged":
      return `Switched to ${kind.model}`;
    case "statusReported":
      return `Reported: ${kind.reason}`;
    case "reviewRequested":
      return `${event.combinedReview ? "Combined review" : "Review"} requested (${kind.request.reviewerModel})`;
    case "reviewed":
      return `${event.combinedReview ? "Combined review" : "Reviewed"}: ${kind.review.verdict === "looksGood" ? "looks good" : "needs changes"}`;
    case "checksStarted":
      if (kind.commands.length === 1) {
        return `${event.combinedReview ? "Combined" : "Required"} check started`;
      }
      return `${kind.commands.length} ${event.combinedReview ? "combined" : "required"} checks started`;
    case "checksEnded":
      return `${event.combinedReview ? "Combined" : "Required"} ${kind.failed.length === 0 ? "checks passed" : `check failed: ${kind.failed.join(", ")}`}`;
    case "checksStopped":
      return `${event.combinedReview ? "Combined" : "Required"} checks stopped`;
    case "sessionStateChanged":
      switch (kind.to) {
        case "active":
          return "Crewmate resumed";
        case "dead":
          return "Crewmate stopped";
        case "closed":
          return "Crewmate left";
      }
  }
}

function ticketWords(kind: Extract<TaskEvent["kind"], { type: "ticketWriteEnded" }>): string {
  const ticket = kind.ticket ? ` ${kind.ticket}` : "";
  if (kind.result === "sent") {
    switch (kind.write) {
      case "comment":
        return `Commented on ticket${ticket}`;
      case "state":
        return `Changed ticket${ticket} to ${kind.note}`;
      case "create":
        return `Created ticket${ticket}: ${kind.note}`;
    }
  }
  const what = { comment: "Comment", state: "New state", create: "New work item" }[kind.write];
  return `${what} not sent: ${kind.note}`;
}

export type EventDot = "hot" | "accent" | "idle";

export function eventDot(event: TaskEvent): EventDot {
  const kind = event.kind.type === "onSecondTarget" ? event.kind.step : event.kind;
  if (
    (kind.type === "stateChanged" && kind.to === "waiting") ||
    (kind.type === "statusReported" && kind.state === "waiting") ||
    kind.type === "cardEmitted" ||
    kind.type === "agentSelfApprovalConfigured" ||
    kind.type === "startTextMissing" ||
    kind.type === "pullRequestMergeCardPosted" ||
    kind.type === "untestedWorkCardPosted" ||
    kind.type === "localMergeCardPosted"
  ) {
    return "hot";
  }
  if (kind.type === "checksEnded") {
    return kind.failed.length > 0 ? "hot" : "accent";
  }
  if (kind.type === "ticketWriteEnded") {
    return { sent: "accent", refused: "idle", failed: "hot" }[kind.result] as EventDot;
  }
  if (kind.type === "reviewed") {
    return kind.review.verdict === "needsChanges" ? "hot" : "accent";
  }
  if (
    (kind.type === "stateChanged" && (kind.to === "running" || kind.to === "done")) ||
    kind.type === "decisionAnswered" ||
    kind.type === "noteAcknowledged" ||
    kind.type === "pullRequestMerged" ||
    kind.type === "pullRequestMergeAccepted" ||
    kind.type === "localMerged" ||
    kind.type === "localDiscarded" ||
    kind.type === "movedAway" ||
    kind.type === "movedHere"
  ) {
    return "accent";
  }
  return "idle";
}

function isAutoResume(event: TaskEvent, before: TaskEvent | undefined): boolean {
  const kind = event.kind;
  return (
    kind.type === "stateChanged" &&
    kind.from === "waiting" &&
    (kind.to === "running" || kind.to === "queued") &&
    before !== undefined &&
    before.taskId === event.taskId &&
    before.seq === event.seq - 1 &&
    (before.kind.type === "decisionAnswered" || before.kind.type === "decisionExpired")
  );
}

export function foldedEvent(activity: TaskEvent[]): TaskEvent | undefined {
  const newest = activity[activity.length - 1];
  const before = activity[activity.length - 2];
  return newest && isAutoResume(newest, before) ? before : newest;
}
