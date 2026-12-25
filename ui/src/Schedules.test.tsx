// @vitest-environment jsdom

import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { CreateSchedule, Project, Schedule } from "@contract";

import { Schedules } from "./Schedules";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const project: Project = {
  id: "project-1",
  name: "crewdeck",
  repoPath: "/repos/crewdeck",
  care: "default",
  reviewerModel: null,
  claudeBuilderModel: null,
  workerLocation: "local", finishMode: "land", shareCards: false,
  crewAgent: "devin",
  createdAtMs: 0,
};

const active: Schedule = {
  id: "schedule-1",
  projectId: "project-1",
  name: "Dependencies",
  text: "update dependencies and open a PR",
  rule: { days: ["monday", "tuesday", "wednesday", "thursday", "friday"], hour: 9, minute: 0, timezone: "UTC" },
  paused: false,
  createdAtMs: 0,
  lastRunAtMs: null,
  nextRunAtMs: Date.parse("2026-12-23T09:00:00Z"),
};

const paused: Schedule = {
  ...active,
  id: "schedule-2",
  name: "Weekly notes",
  text: "summarise the week",
  rule: { days: ["friday"], hour: 17, minute: 30, timezone: "America/New_York" },
  paused: true,
  nextRunAtMs: null,
};

let root: Root | null = null;

interface Handlers {
  onCreate: ReturnType<typeof vi.fn<(input: CreateSchedule) => Promise<void>>>;
  onSetPaused: ReturnType<typeof vi.fn<(schedule: Schedule, paused: boolean) => Promise<void>>>;
  onDelete: ReturnType<typeof vi.fn<(schedule: Schedule) => Promise<void>>>;
}

function render(schedules: Schedule[] | null, projects: Project[] = [project]) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const handlers: Handlers = {
    onCreate: vi.fn<(input: CreateSchedule) => Promise<void>>(() => Promise.resolve()),
    onSetPaused: vi.fn<(schedule: Schedule, paused: boolean) => Promise<void>>(() => Promise.resolve()),
    onDelete: vi.fn<(schedule: Schedule) => Promise<void>>(() => Promise.resolve()),
  };
  root = createRoot(container);
  act(() => {
    root?.render(<Schedules schedules={schedules} projects={projects} onClose={() => {}} {...handlers} />);
  });
  return { container, handlers };
}

function row(container: HTMLElement, name: string): HTMLElement {
  const found = container.querySelector<HTMLElement>(`[role="listitem"][aria-label="${name}"]`);
  if (!found) {
    throw new Error(`no row for ${name}`);
  }
  return found;
}

function button(scope: HTMLElement, text: string): HTMLButtonElement {
  const found = [...scope.querySelectorAll("button")].find((candidate) => candidate.textContent === text);
  if (!found) {
    throw new Error(`no button ${text}`);
  }
  return found;
}

function type(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

afterEach(() => {
  act(() => root?.unmount());
  root = null;
  document.body.innerHTML = "";
});

describe("Schedules", () => {
  it("lists each schedule with its rule in plain words, next run and state", () => {
    const { container } = render([active, paused]);
    const first = row(container, "Dependencies");
    expect(first.textContent).toContain("Active");
    expect(first.textContent).toContain("Every weekday at 09:00 (UTC)");
    expect(first.textContent).toContain("Wed 23 Dec, 09:00");
    expect(first.textContent).toContain("update dependencies and open a PR");
    const second = row(container, "Weekly notes");
    expect(second.textContent).toContain("Paused");
    expect(second.textContent).toContain("Every Friday at 17:30 (America/New_York)");
    expect(button(second, "Resume")).toBeDefined();
  });

  it("says when there are no schedules yet", () => {
    const { container } = render([]);
    expect(container.textContent).toContain("No schedules yet");
  });

  it("pauses and resumes a schedule", async () => {
    const { container, handlers } = render([active, paused]);
    await act(async () => button(row(container, "Dependencies"), "Pause").click());
    expect(handlers.onSetPaused).toHaveBeenCalledWith(active, true);
    await act(async () => button(row(container, "Weekly notes"), "Resume").click());
    expect(handlers.onSetPaused).toHaveBeenCalledWith(paused, false);
  });

  it("asks before deleting a schedule", async () => {
    const { container, handlers } = render([active]);
    const entry = row(container, "Dependencies");
    act(() => button(entry, "Delete").click());
    expect(handlers.onDelete).not.toHaveBeenCalled();
    act(() => button(entry, "Keep").click());
    act(() => button(entry, "Delete").click());
    await act(async () => button(entry, "Delete").click());
    expect(handlers.onDelete).toHaveBeenCalledWith(active);
  });

  it("creates a schedule from the form", async () => {
    const { container, handlers } = render([]);
    const form = container.querySelector<HTMLFormElement>('form[aria-label="New schedule"]');
    if (!form) {
      throw new Error("no form");
    }
    type(form.querySelector<HTMLInputElement>('input[aria-label="Schedule name"]')!, "Dependencies");
    type(form.querySelector<HTMLInputElement>('input[aria-label="What to do"]')!, "update dependencies");
    act(() => form.querySelector<HTMLButtonElement>('button[aria-label="Friday"]')?.click());
    act(() => form.querySelector<HTMLButtonElement>('button[aria-label="Sunday"]')?.click());
    type(form.querySelector<HTMLInputElement>('input[aria-label="Time (24-hour)"]')!, "07:30");
    type(form.querySelector<HTMLInputElement>('input[aria-label="Time zone"]')!, "Asia/Tokyo");
    await act(async () => button(form, "Create").click());
    expect(handlers.onCreate).toHaveBeenCalledWith({
      projectId: "project-1",
      name: "Dependencies",
      text: "update dependencies",
      rule: {
        days: ["monday", "tuesday", "wednesday", "thursday", "sunday"],
        hour: 7,
        minute: 30,
        timezone: "Asia/Tokyo",
      },
    });
  });

  it("explains what is missing instead of creating", async () => {
    const { container, handlers } = render([]);
    const form = container.querySelector<HTMLFormElement>('form[aria-label="New schedule"]')!;
    await act(async () => button(form, "Create").click());
    expect(handlers.onCreate).not.toHaveBeenCalled();
    expect(form.textContent).toContain("Give the schedule a name and say what to do.");
  });

  it("shows the backend's refusal on the form", async () => {
    const { container, handlers } = render([]);
    handlers.onCreate.mockImplementation(() => Promise.reject(new Error("`Nowhere/Here` is not a known IANA time zone")));
    const form = container.querySelector<HTMLFormElement>('form[aria-label="New schedule"]')!;
    type(form.querySelector<HTMLInputElement>('input[aria-label="Schedule name"]')!, "Notes");
    type(form.querySelector<HTMLInputElement>('input[aria-label="What to do"]')!, "write notes");
    await act(async () => button(form, "Create").click());
    expect(form.textContent).toContain("is not a known IANA time zone");
  });
});
