import { describe, expect, it } from "vitest";

import type { TaskEvent } from "@contract";

import { eventDot, eventWords, foldedEvent, formatAge } from "./events";

function event(kind: TaskEvent["kind"], seq = 1, taskId = "t"): TaskEvent {
  return { seq, taskId, atMs: 0, kind };
}

describe("formatAge", () => {
  it("formats the ladder", () => {
    expect(formatAge(5_000)).toBe("now");
    expect(formatAge(2 * 60_000)).toBe("2m");
    expect(formatAge(3 * 3_600_000)).toBe("3h");
    expect(formatAge(2 * 86_400_000)).toBe("2d");
  });
});

describe("a step on the second target", () => {
  it("is named as such and keeps the dot of the step", () => {
    const merged = event({ type: "onSecondTarget", step: { type: "pullRequestMerged", url: "u", head: "h" } });
    expect(eventWords(merged)).toBe("Second target: Merged");
    expect(eventDot(merged)).toBe("accent");
  });
});

describe("a card about work that no tester has", () => {
  it("is a question to the user", () => {
    const asked = event({ type: "untestedWorkCardPosted", cardId: "c", target: "test/integration", head: "h" });
    expect(eventWords(asked)).toBe("Asked how to go on without a test");
    expect(eventDot(asked)).toBe("hot");
  });
});

describe("a write to a ticket", () => {
  const ended = (change: Partial<Extract<TaskEvent["kind"], { type: "ticketWriteEnded" }>>) =>
    event({ type: "ticketWriteEnded", write: "comment", ticket: 4312, result: "sent", note: "Fixed", ...change });

  it("names the ticket when it was sent", () => {
    expect(eventWords(event({ type: "ticketLinked", ticket: 4312 }))).toBe("Own ticket: 4312");
    expect(eventWords(ended({}))).toBe("Commented on ticket 4312");
    expect(eventWords(ended({ write: "state", note: "Resolved" }))).toBe("Changed ticket 4312 to Resolved");
    expect(eventWords(ended({ write: "create", ticket: 4400, note: "Totals" }))).toBe("Created ticket 4400: Totals");
    expect(eventDot(ended({}))).toBe("accent");
  });

  it("says why it was not sent", () => {
    const refused = ended({ write: "create", ticket: null, result: "refused", note: "the card was not answered with yes" });
    expect(eventWords(refused)).toBe("New work item not sent: the card was not answered with yes");
    expect(eventDot(refused)).toBe("idle");
    expect(eventDot(ended({ result: "failed" }))).toBe("hot");
  });
});

describe("eventWords", () => {
  it("gives the reason only for a task whose cloud crewmate is held back", () => {
    const waits = (reason: string) =>
      eventWords(event({ type: "stateChanged", from: "running", to: "waiting", reason }));
    const held = "its crewmate works in the cloud, and laptop was not heard";
    expect(waits(held)).toBe(`Waiting: ${held}`);
    expect(waits("the work is ready for a merge decision")).toBe("Waiting on you");
    expect(waits("a decision card is open")).toBe("Waiting on you");
  });

  it("renders every kind", () => {
    expect(eventWords(event({ type: "created", title: "x" }))).toBe("Created");
    expect(
      eventWords(event({ type: "stateChanged", from: "queued", to: "running" })),
    ).toBe("Started");
    expect(
      eventWords(event({ type: "stateChanged", from: "waiting", to: "running" })),
    ).toBe("Resumed");
    expect(
      eventWords(event({ type: "stateChanged", from: "waiting", to: "queued" })),
    ).toBe("Queued");
    expect(
      eventWords(event({ type: "stateChanged", from: "running", to: "waiting" })),
    ).toBe("Waiting on you");
    expect(
      eventWords(event({ type: "stateChanged", from: "running", to: "done" })),
    ).toBe("Done");
    expect(
      eventWords(event({ type: "stateChanged", from: "running", to: "failed" })),
    ).toBe("Failed");
    expect(
      eventWords(event({ type: "stateChanged", from: "running", to: "cancelled" })),
    ).toBe("Cancelled");
    expect(eventWords(event({ type: "cardEmitted", cardId: "c" }))).toBe("Sent a card");
    expect(
      eventWords(
        event({ type: "decisionAnswered", cardId: "card-1", optionId: "merge", label: "Merge" }),
      ),
    ).toBe('You chose "Merge"');
    expect(eventWords(event({ type: "noteAcknowledged", cardId: "c" }))).toBe("You acknowledged it");
    expect(eventWords(event({ type: "cardShared", cardId: "c" }))).toBe("You shared a card as a link");
    expect(eventWords(event({ type: "cardLinkRemoved", cardId: "c" }))).toBe("You removed the link of a card");
    expect(eventWords(event({ type: "sessionRecorded", sessionId: "s" }))).toBe(
      "Crewmate joined",
    );
    expect(eventWords(event({ type: "sessionResumed", sessionId: "s" }))).toBe(
      "Crewmate resumed",
    );
    expect(eventWords(event({ type: "agentSelfApprovalConfigured" }))).toBe(
      "this project configures the agent to approve some tools by itself",
    );
    expect(eventDot(event({ type: "agentSelfApprovalConfigured" }))).toBe("hot");
    const change = { base: "main", baseHead: "b", head: "h" };
    expect(eventWords(event({ type: "checksStarted", ...change, commands: ["npm test"] }))).toBe("Required check started");
    expect(eventWords(event({ type: "checksStarted", ...change, commands: ["a", "b"] }))).toBe("2 required checks started");
    expect(eventWords(event({ type: "checksEnded", ...change, failed: [] }))).toBe("Required checks passed");
    expect(eventWords(event({ type: "checksEnded", ...change, failed: ["npm test"] }))).toBe(
      "Required check failed: npm test",
    );
    expect(eventWords(event({ type: "checksStopped", ...change }))).toBe("Required checks stopped");
    expect(eventWords(event({ type: "rememberedCommandAllowed", sessionId: "s", command: "npm test" }))).toBe(
      "Allowed without a card: npm test",
    );
    expect(eventWords(event({ type: "assistantSessionStartedFresh" }))).toBe(
      "Assistant started a fresh session",
    );
    expect(eventDot(event({ type: "sessionResumed", sessionId: "s" }))).toBe("idle");
    expect(
      eventWords(event({ type: "sessionSettingsChanged", sessionId: "s", model: "opus" })),
    ).toBe("Switched to opus");
    expect(
      eventWords(event({ type: "decisionExpired", cardId: "c", reason: "withdrawn" })),
    ).toBe("Card expired");
    expect(
      eventWords(event({ type: "sessionStateChanged", sessionId: "s", from: "dead", to: "active" })),
    ).toBe("Crewmate resumed");
    expect(
      eventWords(event({ type: "sessionStateChanged", sessionId: "s", from: "active", to: "dead" })),
    ).toBe("Crewmate stopped");
    expect(
      eventWords(event({ type: "sessionStateChanged", sessionId: "s", from: "active", to: "closed" })),
    ).toBe("Crewmate left");
    expect(
      eventWords(
        event({ type: "pullRequestOpened", url: "u", head: "h", number: 1, branch: "b" }),
      ),
    ).toBe("Pull request opened");
    expect(
      eventWords(event({ type: "pullRequestMergeCardPosted", cardId: "c", url: "u", head: "h" })),
    ).toBe("Merge question sent");
    expect(eventWords(event({ type: "pullRequestMergeSent", cardId: "c", url: "u", head: "h" }))).toBe(
      "Merge sent to GitHub",
    );
    expect(eventWords(event({ type: "pullRequestMerged", url: "u", head: "h" }))).toBe(
      "Merged",
    );
    expect(eventWords(
        event({ type: "pullRequestMergeAccepted", cardId: "c", url: "u", head: "h" }),
      ),
    ).toBe("Merge accepted");
    expect(
      eventWords(
        event({ type: "pullRequestMergeDropped", cardId: "c", url: "u", head: "h" }),
      ),
    ).toBe("Merge dropped");
    expect(
      eventWords(
        event({
          type: "pullRequestMergeRefused",
          cardId: "c",
          url: "u",
          expectedHead: "h",
          actualHead: "n",
          reason: "moved",
        }),
      ),
    ).toBe("Merge refused");
    expect(
      eventWords(
        event({ type: "statusReported", sessionId: "s", state: "waiting", reason: "needs an answer" }),
      ),
    ).toBe("Reported: needs an answer");
    expect(
      eventWords(event({ type: "localMergeCardPosted", cardId: "c", branch: "b", base: "main", head: "h" })),
    ).toBe("Merge question sent");
    expect(
      eventWords(event({ type: "localMerged", cardId: "c", branch: "b", base: "main", head: "h" })),
    ).toBe("Merged");
    expect(
      eventWords(
        event({
          type: "localMergeRefused",
          cardId: "c",
          branch: "b",
          base: "main",
          expectedHead: "h",
          actualHead: "n",
          reason: "dirty",
          action: "land",
        }),
      ),
    ).toBe("Merge refused");
    expect(
      eventWords(
        event({
          type: "localMergeRefused",
          cardId: "c",
          branch: "b",
          base: "main",
          expectedHead: "h",
          actualHead: "n",
          reason: "dirty",
          action: "discard",
        }),
      ),
    ).toBe("Discard refused");
    expect(
      eventWords(
        event({
          type: "localDiscarded",
          cardId: "c",
          branch: "b",
          base: "main",
          head: "h",
          keptRef: "refs/crewdeck/kept/t",
        }),
      ),
    ).toBe("Discarded");

    const request = {
      head: "h",
      base: "b",
      builderModel: "swe",
      reviewerModel: "opus",
    };
    const review = {
      head: "h",
      verdict: "looksGood" as const,
      reviewerModel: "opus",
      summary: "fine",
      findings: [],
    };
    expect(eventWords(event({ type: "reviewRequested", sessionId: "s", request }))).toBe(
      "Review requested (opus)",
    );
    expect(eventWords(event({ type: "reviewed", sessionId: "s", review }))).toBe(
      "Reviewed: looks good",
    );
    expect(
      eventWords(
        event({ type: "reviewed", sessionId: "s", review: { ...review, verdict: "needsChanges" } }),
      ),
    ).toBe("Reviewed: needs changes");
    const combined = (kind: TaskEvent["kind"]) => eventWords({ ...event(kind), combinedReview: true });
    expect(combined({ type: "reviewRequested", sessionId: "s", request })).toBe(
      "Combined review requested (opus)",
    );
    expect(combined({ type: "reviewed", sessionId: "s", review })).toBe("Combined review: looks good");
    expect(
      combined({ type: "reviewed", sessionId: "s", review: { ...review, verdict: "needsChanges" } }),
    ).toBe("Combined review: needs changes");
    expect(combined({ type: "checksStarted", ...change, commands: ["npm test"] })).toBe("Combined check started");
    expect(combined({ type: "checksStarted", ...change, commands: ["a", "b"] })).toBe("2 combined checks started");
    expect(combined({ type: "checksEnded", ...change, failed: [] })).toBe("Combined checks passed");
    expect(combined({ type: "checksEnded", ...change, failed: ["npm test"] })).toBe("Combined check failed: npm test");
    expect(combined({ type: "checksStopped", ...change })).toBe("Combined checks stopped");
  });
});

describe("eventDot", () => {
  it("maps states to colors", () => {
    expect(eventDot(event({ type: "stateChanged", from: "running", to: "waiting" }))).toBe("hot");
    expect(eventDot(event({ type: "stateChanged", from: "queued", to: "running" }))).toBe("accent");
    expect(eventDot(event({ type: "stateChanged", from: "running", to: "done" }))).toBe("accent");
    expect(eventDot(event({ type: "decisionAnswered", cardId: "c", optionId: "x", label: "X" }))).toBe("accent");
    expect(eventDot(event({ type: "created", title: "x" }))).toBe("idle");
    expect(
      eventDot(event({ type: "statusReported", sessionId: "s", state: "waiting", reason: "r" })),
    ).toBe("hot");
    expect(
      eventDot(event({ type: "statusReported", sessionId: "s", state: "running", reason: "r" })),
    ).toBe("idle");
    expect(eventDot(event({ type: "noteAcknowledged", cardId: "c" }))).toBe("accent");
    expect(eventDot(event({ type: "cardEmitted", cardId: "c" }))).toBe("hot");
    expect(
      eventDot(event({ type: "pullRequestMergeCardPosted", cardId: "c", url: "u", head: "h" })),
    ).toBe("hot");
    expect(
      eventDot(event({ type: "localMergeCardPosted", cardId: "c", branch: "b", base: "main", head: "h" })),
    ).toBe("hot");
    expect(eventDot(event({ type: "pullRequestMerged", url: "u", head: "h" }))).toBe("accent");
    expect(
      eventDot(event({ type: "pullRequestMergeAccepted", cardId: "c", url: "u", head: "h" })),
    ).toBe("accent");
    expect(eventDot(event({ type: "localMerged", cardId: "c", branch: "b", base: "main", head: "h" }))).toBe("accent");
    expect(
      eventDot(
        event({
          type: "localDiscarded",
          cardId: "c",
          branch: "b",
          base: "main",
          head: "h",
          keptRef: "refs/crewdeck/kept/t",
        }),
      ),
    ).toBe("accent");

    const review = {
      head: "h",
      verdict: "looksGood" as const,
      reviewerModel: "opus",
      summary: "fine",
      findings: [],
    };
    expect(eventDot(event({ type: "reviewed", sessionId: "s", review }))).toBe("accent");
    expect(
      eventDot(
        event({ type: "reviewed", sessionId: "s", review: { ...review, verdict: "needsChanges" } }),
      ),
    ).toBe("hot");
  });
});

describe("foldedEvent", () => {
  const resume = (seq: number, taskId = "t", to: "running" | "queued" = "running") =>
    event({ type: "stateChanged", from: "waiting", to }, seq, taskId);

  it("is undefined with no activity", () => {
    expect(foldedEvent([])).toBeUndefined();
  });

  it("shows the decision receipt instead of the resume it caused", () => {
    const answered = event(
      { type: "decisionAnswered", cardId: "c", optionId: "merge", label: "Merge" },
      7,
    );
    const folded = foldedEvent([event({ type: "created", title: "x" }, 6), answered, resume(8)]);
    expect(folded).toBe(answered);
    expect(eventWords(folded!)).toBe('You chose "Merge"');
  });

  it("shows the decision receipt instead of the queued resume it caused", () => {
    const answered = event(
      { type: "decisionAnswered", cardId: "c", optionId: "merge", label: "Merge" },
      7,
    );
    const folded = foldedEvent([answered, resume(8, "t", "queued")]);
    expect(folded).toBe(answered);
    expect(eventWords(folded!)).toBe('You chose "Merge"');
  });

  it("shows the expiry receipt instead of the resume it caused", () => {
    const expired = event({ type: "decisionExpired", cardId: "c", reason: "withdrawn" }, 7);
    const folded = foldedEvent([expired, resume(8)]);
    expect(folded).toBe(expired);
    expect(eventWords(folded!)).toBe("Card expired");
  });

  it("shows a resume that no resolution caused", () => {
    const answered = event(
      { type: "decisionAnswered", cardId: "c", optionId: "x", label: "X" },
      3,
      "other",
    );
    const unrelated = resume(4);
    expect(foldedEvent([answered, unrelated])).toBe(unrelated);
    const late = resume(9);
    expect(
      foldedEvent([
        event({ type: "decisionAnswered", cardId: "c", optionId: "x", label: "X" }, 3),
        late,
      ]),
    ).toBe(late);
    expect(foldedEvent([late])).toBe(late);
  });

  it("does not treat a note acknowledgement as a resume cause", () => {
    const noted = event({ type: "noteAcknowledged", cardId: "c" }, 3);
    const changed = resume(4);
    expect(foldedEvent([noted, changed])).toBe(changed);
  });

  it("shows the newest event otherwise", () => {
    const started = event({ type: "stateChanged", from: "queued", to: "running" }, 2);
    expect(foldedEvent([event({ type: "created", title: "x" }, 1), started])).toBe(started);
  });
});
