import type { Schedule, ScheduleRule, Weekday } from "@contract";

export const weekdays: Weekday[] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];

const dayNames: Record<Weekday, string> = {
  monday: "Monday",
  tuesday: "Tuesday",
  wednesday: "Wednesday",
  thursday: "Thursday",
  friday: "Friday",
  saturday: "Saturday",
  sunday: "Sunday",
};

export function dayName(day: Weekday): string {
  return dayNames[day];
}

export function dayShort(day: Weekday): string {
  return dayNames[day].slice(0, 3);
}

function sameDays(days: Weekday[], expected: Weekday[]): boolean {
  return days.length === expected.length && expected.every((day) => days.includes(day));
}

export function daysText(days: Weekday[]): string {
  const ordered = weekdays.filter((day) => days.includes(day));
  if (sameDays(ordered, weekdays)) {
    return "Every day";
  }
  if (sameDays(ordered, weekdays.slice(0, 5))) {
    return "Every weekday";
  }
  if (sameDays(ordered, weekdays.slice(5))) {
    return "Every weekend day";
  }
  if (ordered.length === 0) {
    return "Never";
  }
  const names = ordered.map(dayName);
  const last = names.pop();
  return names.length === 0 ? `Every ${last}` : `Every ${names.join(", ")} and ${last}`;
}

function twoDigits(value: number): string {
  return String(value).padStart(2, "0");
}

export function ruleText(rule: ScheduleRule): string {
  return `${daysText(rule.days)} at ${twoDigits(rule.hour)}:${twoDigits(rule.minute)} (${rule.timezone})`;
}

export function localTimeZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
}

export function nextRunText(schedule: Schedule, here: string = localTimeZone()): string {
  if (schedule.paused) {
    return "Paused";
  }
  if (schedule.nextRunAtMs === null || schedule.nextRunAtMs === undefined) {
    return "Not planned";
  }
  const zone = schedule.rule.timezone;
  const parts = new Intl.DateTimeFormat("en-GB", {
    timeZone: zone,
    weekday: "short",
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
    hourCycle: "h23",
  }).formatToParts(new Date(schedule.nextRunAtMs));
  const part = (type: Intl.DateTimeFormatPartTypes) => parts.find((entry) => entry.type === type)?.value ?? "";
  const text = `${part("weekday")} ${part("day")} ${part("month")}, ${part("hour")}:${part("minute")}`;
  return zone === here ? text : `${text} ${zone}`;
}

export function parseTime(text: string): { hour: number; minute: number } | null {
  const match = /^(\d{1,2}):(\d{2})$/.exec(text.trim());
  if (!match) {
    return null;
  }
  const hour = Number(match[1]);
  const minute = Number(match[2]);
  if (hour > 23 || minute > 59) {
    return null;
  }
  return { hour, minute };
}
