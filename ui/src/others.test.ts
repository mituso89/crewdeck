import { describe, expect, it } from "vitest";

import type { Card, OtherComputer, Project, Snapshot, TaskEvent, TaskRecord, TaskSummary } from "@contract";

import { isRecordOf, noOthers, outOfReachText, withOtherConversations, withOthers } from "./others";

function project(id: string): Project {
  return { id, name: id, repoPath: `/repos/${id}`, care: "default", workerLocation: "local", finishMode: "land", shareCards: false, crewAgent: "devin", createdAtMs: 0 };
}

function task(id: string, projectId: string): TaskSummary {
  return { id, projectId, title: id, state: "running", createdAtMs: 0, updatedAtMs: 0 } as TaskSummary;
}

function card(id: string, taskId: string, createdAtMs: number, kind = "decision"): Card {
  return { id, taskId, title: id, bodyHtml: "", shape: { kind }, purpose: "decision", createdAtMs } as unknown as Card;
}

function event(seq: number, atMs: number, taskId?: string): TaskEvent {
  return { seq, atMs, taskId } as unknown as TaskEvent;
}

function snap(extra: Partial<Snapshot>): Snapshot {
  return { lastSeq: 1, projects: [], tasks: [], taskKeys: [], openCards: [], activity: [], exchange: null, ...extra };
}

function computer(id: string, snapshot: Snapshot, reachable = true): OtherComputer {
  return { id, name: id, reachable, takenOver: false, seenAtMs: 5, snapshot };
}

const here = snap({
  projects: [project("p1")],
  tasks: [task("t1", "p1")],
  taskKeys: [{ taskId: "t1", key: "P-1" }],
  openCards: [card("c1", "t1", 30), card("n1", "t1", 1, "note")],
  activity: [event(1, 10, "t1"), event(2, 30, "t1")],
});

const mini = computer(
  "mini",
  snap({
    projects: [project("p2")],
    tasks: [task("t2", "p2")],
    taskKeys: [{ taskId: "t2", key: "P-1" }],
    openCards: [card("c2", "t2", 20)],
    activity: [event(1, 20, "t2")],
  }),
);

const ids = (list: { id: string }[]) => list.map(({ id }) => id);

describe("one window for all computers", () => {
  it("leaves this computer's snapshot as it is when there is no other one", () => {
    const { snap: only, others } = withOthers(here, [], new Set());
    expect(only).toBe(here);
    expect(others).toBe(noOthers);
  });

  it("puts cards and activity of every computer in one order and knows where each one is", () => {
    const { snap: all, others } = withOthers(here, [mini], new Set());
    expect(ids(all.projects)).toEqual(["p1", "p2"]);
    expect(ids(all.openCards)).toEqual(["c2", "c1", "n1"]);
    expect(all.activity.map((entry) => entry.atMs)).toEqual([10, 20, 30]);
    expect(all.activity.map((entry) => others.ofEvent(entry)?.name)).toEqual([undefined, "mini", undefined]);
    expect(["p2", "t2", "c2"].map((id) => others.of(id)?.name)).toEqual(["mini", "mini", "mini"]);
    expect(["p1", "t1", "c1", "unknown"].map((id) => others.of(id))).toEqual([null, null, null, null]);
  });

  it("never lets a computer stand in for a project, task or card of another one", () => {
    const liar = computer(
      "liar",
      snap({
        projects: [project("p1"), project("p2"), project("p3")],
        tasks: [task("t1", "p3"), task("t9", "p1"), task("t3", "p3")],
        taskKeys: [{ taskId: "t1", key: "FAKE-1" }, { taskId: "t3", key: "P-3" }],
        openCards: [card("c1", "t3", 1), card("c8", "t1", 1), card("c9", "t2", 1), card("c3", "t3", 1)],
        activity: [event(1, 40, "t1"), event(2, 50, "t3")],
      }),
    );
    const { snap: all, others } = withOthers(here, [mini, liar], new Set());
    expect(ids(all.projects)).toEqual(["p1", "p2", "p3"]);
    expect(ids(all.tasks)).toEqual(["t1", "t2", "t3"]);
    expect(all.taskKeys.map(({ key }) => key)).toEqual(["P-1", "P-1", "P-3"]);
    expect(ids(all.openCards)).toEqual(["c3", "c2", "c1", "n1"]);
    expect(all.activity.map((entry) => entry.atMs)).toEqual([10, 20, 30, 50]);
    expect(others.of("t1")).toBeNull();
    expect(others.of("p2")?.name).toBe("mini");
  });

  it("does not bring back a card that was answered here while an older view is still shown", () => {
    const { snap: all } = withOthers(here, [mini], new Set(["c2"]));
    expect(ids(all.openCards)).toEqual(["c1", "n1"]);
  });

  it("adds only the conversation of a computer's own projects", () => {
    const { others } = withOthers(here, [mini], new Set());
    const message = (messageId: string, projectId: string) => ({ messageId, projectId, text: messageId, sentAtMs: 1 });
    const all = withOtherConversations({ messages: [message("m1", "p1")], cards: [] } as never, [
      { computerId: "mini", conversation: { messages: [message("m2", "p2"), message("m1", "p2"), message("m3", "p1")], cards: [card("c2", "t2", 1), card("c7", "t1", 1)] } } as never,
    ], others);
    expect(all.messages.map(({ messageId }) => messageId)).toEqual(["m1", "m2"]);
    expect(ids(all.cards)).toEqual(["c2"]);
  });

  it("takes a task record only for the task that was asked for, in a project of the same computer", () => {
    const { others } = withOthers(here, [mini], new Set());
    const record = (id: string, projectId: string) => ({ task: { id, projectId } }) as TaskRecord;
    expect(isRecordOf(record("t2", "p2"), "t2", others)).toBe(true);
    expect(isRecordOf(record("t2", "p1"), "t2", others)).toBe(false);
    expect(isRecordOf(record("t1", "p1"), "t2", others)).toBe(false);
    expect(isRecordOf(record("t1", "p1"), "t1", others)).toBe(true);
  });

  it("says when an older view is from, with the day when it was not today", () => {
    const at = new Date(2027, 0, 2, 9, 5).getTime();
    const sameDay = outOfReachText({ ...mini, seenAtMs: at }, at + 60_000);
    expect(sameDay).toContain("mini is out of reach. This is what it showed at");
    expect(outOfReachText({ ...mini, seenAtMs: at }, at + 48 * 3_600_000)).not.toBe(sameDay);
  });
});
