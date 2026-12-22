import { describe, expect, it } from "vitest";

import type { Schedule } from "@contract";

import { daysText, nextRunText, parseTime, ruleText } from "./scheduleText";

const schedule: Schedule = {
  id: "schedule-1",
  projectId: "project-1",
  name: "Dependencies",
  text: "update dependencies and open a PR",
  rule: { days: ["monday", "tuesday", "wednesday", "thursday", "friday"], hour: 9, minute: 0, timezone: "Europe/Berlin" },
  paused: false,
  createdAtMs: 0,
  lastRunAtMs: null,
  nextRunAtMs: Date.parse("2026-12-23T08:00:00Z"),
};

describe("ruleText", () => {
  it("reads common day sets in plain words", () => {
    expect(ruleText(schedule.rule)).toBe("Every weekday at 09:00 (Europe/Berlin)");
    expect(daysText(["sunday", "saturday"])).toBe("Every weekend day");
    expect(daysText(["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"])).toBe(
      "Every day",
    );
    expect(daysText(["wednesday"])).toBe("Every Wednesday");
    expect(daysText(["friday", "monday", "wednesday"])).toBe("Every Monday, Wednesday and Friday");
  });
});

describe("nextRunText", () => {
  it("shows the next run in the schedule's own time zone", () => {
    expect(nextRunText(schedule, "Europe/Berlin")).toBe("Wed 23 Dec, 09:00");
    expect(nextRunText(schedule, "Asia/Tokyo")).toBe("Wed 23 Dec, 09:00 Europe/Berlin");
  });

  it("says when a schedule is paused", () => {
    expect(nextRunText({ ...schedule, paused: true, nextRunAtMs: null })).toBe("Paused");
  });
});

describe("parseTime", () => {
  it("accepts 24-hour times only", () => {
    expect(parseTime("09:00")).toEqual({ hour: 9, minute: 0 });
    expect(parseTime("7:45")).toEqual({ hour: 7, minute: 45 });
    expect(parseTime("24:00")).toBeNull();
    expect(parseTime("9")).toBeNull();
  });
});
