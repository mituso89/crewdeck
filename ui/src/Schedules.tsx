import { type FormEvent, useState } from "react";

import type { CreateSchedule, Project, Schedule, Weekday } from "@contract";

import { KeyTip } from "./Shortcuts";
import { dayName, dayShort, localTimeZone, nextRunText, parseTime, ruleText, weekdays } from "./scheduleText";

interface SchedulesProps {
  schedules: Schedule[] | null;
  projects: Project[];
  onClose: (event: { detail: number }) => void;
  onCreate: (input: CreateSchedule) => Promise<void>;
  onSetPaused: (schedule: Schedule, paused: boolean) => Promise<void>;
  onDelete: (schedule: Schedule) => Promise<void>;
}

function errorMessage(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

interface RowProps {
  schedule: Schedule;
  projectName: string | null;
  onSetPaused: (schedule: Schedule, paused: boolean) => Promise<void>;
  onDelete: (schedule: Schedule) => Promise<void>;
}

function ScheduleRow({ schedule, projectName, onSetPaused, onDelete }: RowProps) {
  const [confirming, setConfirming] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const act = (work: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    work()
      .catch((cause: unknown) => setError(errorMessage(cause)))
      .finally(() => setBusy(false));
  };
  return (
    <div className="schedule-row" role="listitem" aria-label={schedule.name}>
      <div className="schedule-main">
        <div className="schedule-name">
          <span className={schedule.paused ? "schedule-state paused" : "schedule-state"}>
            {schedule.paused ? "Paused" : "Active"}
          </span>
          <span className="title">{schedule.name}</span>
          {projectName && <span className="schedule-project">{projectName}</span>}
        </div>
        <div className="schedule-rule">{ruleText(schedule.rule)}</div>
        <div className="schedule-text">{schedule.text}</div>
        {error && <div className="schedule-error">{error}</div>}
      </div>
      <div className="schedule-next">
        <span className="board-label">Next run</span>
        <span className="mono">{nextRunText(schedule)}</span>
      </div>
      <div className="schedule-actions">
        {confirming ? (
          <>
            <button type="button" className="btn ghost small" disabled={busy} onClick={() => setConfirming(false)}>
              Keep
            </button>
            <button
              type="button"
              className="btn danger small"
              disabled={busy}
              onClick={() => act(() => onDelete(schedule))}
            >
              Delete
            </button>
          </>
        ) : (
          <>
            <button
              type="button"
              className="btn ghost small"
              disabled={busy}
              onClick={() => act(() => onSetPaused(schedule, !schedule.paused))}
            >
              {schedule.paused ? "Resume" : "Pause"}
            </button>
            <button
              type="button"
              className="btn ghost small"
              disabled={busy}
              aria-label={`Delete ${schedule.name}`}
              onClick={() => setConfirming(true)}
            >
              Delete
            </button>
          </>
        )}
      </div>
    </div>
  );
}

interface FormProps {
  projects: Project[];
  onCreate: (input: CreateSchedule) => Promise<void>;
}

function CreateForm({ projects, onCreate }: FormProps) {
  const [name, setName] = useState("");
  const [text, setText] = useState("");
  const [projectId, setProjectId] = useState(projects[0]?.id ?? "");
  const [days, setDays] = useState<Weekday[]>(weekdays.slice(0, 5));
  const [time, setTime] = useState("09:00");
  const [timezone, setTimezone] = useState(localTimeZone);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const chosenProject = projects.some((project) => project.id === projectId) ? projectId : (projects[0]?.id ?? "");

  const toggleDay = (day: Weekday) => {
    setDays((current) =>
      current.includes(day) ? current.filter((entry) => entry !== day) : weekdays.filter((entry) => entry === day || current.includes(entry)),
    );
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const parsed = parseTime(time);
    if (!chosenProject) {
      setError("Add a project in settings first.");
      return;
    }
    if (!name.trim() || !text.trim()) {
      setError("Give the schedule a name and say what to do.");
      return;
    }
    if (days.length === 0) {
      setError("Pick at least one day.");
      return;
    }
    if (!parsed) {
      setError("Write the time as HH:MM, for example 09:00.");
      return;
    }
    setBusy(true);
    setError(null);
    onCreate({
      projectId: chosenProject,
      name: name.trim(),
      text: text.trim(),
      rule: { days, hour: parsed.hour, minute: parsed.minute, timezone: timezone.trim() },
    })
      .then(() => {
        setName("");
        setText("");
      })
      .catch((cause: unknown) => setError(errorMessage(cause)))
      .finally(() => setBusy(false));
  };

  return (
    <form className="schedule-form" aria-label="New schedule" onSubmit={submit}>
      <div className="board-label">New schedule</div>
      <div className="schedule-fields">
        <input
          className="settings-input"
          value={name}
          placeholder="Name"
          aria-label="Schedule name"
          onChange={(event) => setName(event.target.value)}
        />
        {projects.length > 1 && (
          <select
            className="settings-input"
            value={chosenProject}
            aria-label="Project"
            onChange={(event) => setProjectId(event.target.value)}
          >
            {projects.map((project) => (
              <option key={project.id} value={project.id}>
                {project.name}
              </option>
            ))}
          </select>
        )}
      </div>
      <input
        className="settings-input schedule-what"
        value={text}
        placeholder="What the assistant should do, for example: update dependencies and open a PR"
        aria-label="What to do"
        onChange={(event) => setText(event.target.value)}
      />
      <div className="schedule-fields">
        <div className="schedule-days" role="group" aria-label="Days">
          {weekdays.map((day) => (
            <button
              key={day}
              type="button"
              className={days.includes(day) ? "day-toggle on" : "day-toggle"}
              aria-pressed={days.includes(day)}
              aria-label={dayName(day)}
              onClick={() => toggleDay(day)}
            >
              {dayShort(day)}
            </button>
          ))}
        </div>
        <input
          className="settings-input mono schedule-time"
          value={time}
          placeholder="09:00"
          inputMode="numeric"
          aria-label="Time (24-hour)"
          onChange={(event) => setTime(event.target.value)}
        />
        <input
          className="settings-input mono schedule-zone"
          value={timezone}
          placeholder="Europe/Berlin"
          aria-label="Time zone"
          onChange={(event) => setTimezone(event.target.value)}
        />
        <button type="submit" className="btn primary small" disabled={busy}>
          Create
        </button>
      </div>
      {error && <div className="schedule-error">{error}</div>}
    </form>
  );
}

export function Schedules({ schedules, projects, onClose, onCreate, onSetPaused, onDelete }: SchedulesProps) {
  const names = new Map(projects.map((project) => [project.id, project.name]));
  return (
    <div className="stack">
      <article className="card schedules" role="dialog" aria-label="Schedules">
        <div className="row">
          <span className="board-heading">Schedules</span>
          <span style={{ flex: 1 }} />
          <div className="card-tools">
            <button type="button" className="tool-btn" aria-label="Close schedules" onClick={onClose}>
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true">
                <path d="m2 2 8 8M10 2l-8 8" />
              </svg>
              <KeyTip id="schedules.toggle" name="Close schedules" />
            </button>
          </div>
        </div>
        <div className="board-body">
          {schedules === null ? (
            <div className="board-empty">Loading schedules…</div>
          ) : schedules.length === 0 ? (
            <div className="board-empty">No schedules yet. Each run becomes an ordinary task for the assistant.</div>
          ) : (
            <div role="list" aria-label="All schedules">
              {schedules.map((schedule) => (
                <ScheduleRow
                  key={schedule.id}
                  schedule={schedule}
                  projectName={projects.length > 1 ? (names.get(schedule.projectId) ?? "Unknown project") : null}
                  onSetPaused={onSetPaused}
                  onDelete={onDelete}
                />
              ))}
            </div>
          )}
          {projects.length === 0 ? (
            <div className="board-empty">Add a project in settings to create a schedule.</div>
          ) : (
            <CreateForm projects={projects} onCreate={onCreate} />
          )}
        </div>
      </article>
    </div>
  );
}
