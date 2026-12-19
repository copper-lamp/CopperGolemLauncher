// Local-day reminder data and recurrence. Stored in the kernel setting `home.reminders`.
import { addDaysToKey, dayKeyDiff, isValidDayKey, todayKey, type DayKey } from "./datetime";

export type ReminderRepeat = "none" | "daily" | "weekly";

export interface Reminder {
  id: string;
  title: string;
  date: DayKey;
  allDay: boolean;
  time?: string;
  note?: string;
  instance?: string;
  repeat: ReminderRepeat;
  completedDates?: DayKey[];
  createdAt: string;
}

export interface ReminderDraft {
  title: string;
  date: DayKey;
  allDay: boolean;
  time: string;
  note: string;
  instance: string;
  repeat: ReminderRepeat;
}

const TIME_PATTERN = /^([01]\d|2[0-3]):[0-5]\d$/;

function isRepeat(value: unknown): value is ReminderRepeat {
  return value === "none" || value === "daily" || value === "weekly";
}

function optionalText(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value : undefined;
}

function newId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `reminder-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}

function validCompletions(reminder: Reminder, dates: unknown[]): DayKey[] {
  return [...new Set(dates.filter(isValidDayKey).filter((day) => occursOn(reminder, day)))].sort();
}

export function normalizeReminders(value: unknown): Reminder[] {
  if (!Array.isArray(value)) return [];
  const reminders: Reminder[] = [];
  const ids = new Set<string>();
  for (const raw of value) {
    if (!raw || typeof raw !== "object") continue;
    const record = raw as Record<string, unknown>;
    if (!isValidDayKey(record.date)) continue;
    const time = typeof record.time === "string" && TIME_PATTERN.test(record.time) ? record.time : undefined;
    const allDay = record.allDay === true || !time;
    let id = optionalText(record.id) ?? newId();
    while (ids.has(id)) id = newId();
    ids.add(id);
    const note = optionalText(record.note);
    const instance = optionalText(record.instance);
    const reminder: Reminder = {
      id,
      title: typeof record.title === "string" ? record.title : "",
      date: record.date,
      allDay,
      ...(allDay || !time ? {} : { time }),
      ...(note ? { note } : {}),
      ...(instance ? { instance } : {}),
      repeat: isRepeat(record.repeat) ? record.repeat : "none",
      createdAt: optionalText(record.createdAt) ?? new Date().toISOString(),
    };
    // Accept the previous single-date setting without treating it as a completion watermark.
    const previous = Array.isArray(record.completedDates) ? record.completedDates : [];
    const dates = validCompletions(reminder, [...previous, record.completedOn]);
    if (dates.length) reminder.completedDates = dates;
    reminders.push(reminder);
  }
  return reminders;
}

export function draftError(draft: ReminderDraft): "invalid_title" | "invalid_date" | "invalid_time" | null {
  if (!draft.title.trim()) return "invalid_title";
  if (!isValidDayKey(draft.date)) return "invalid_date";
  if (!draft.allDay && !TIME_PATTERN.test(draft.time)) return "invalid_time";
  return null;
}

export function reminderFromDraft(draft: ReminderDraft, base?: Reminder): Reminder | null {
  if (draftError(draft) || !isRepeat(draft.repeat)) return null;
  const note = draft.note.trim();
  const instance = draft.instance.trim();
  const reminder: Reminder = {
    id: base?.id ?? newId(),
    title: draft.title.trim(),
    date: draft.date,
    allDay: draft.allDay,
    ...(draft.allDay ? {} : { time: draft.time }),
    ...(note ? { note } : {}),
    ...(instance ? { instance } : {}),
    repeat: draft.repeat,
    createdAt: base?.createdAt ?? new Date().toISOString(),
  };
  const dates = validCompletions(reminder, base?.completedDates ?? []);
  if (dates.length) reminder.completedDates = dates;
  return reminder;
}

export function draftOf(reminder: Reminder | null, date: DayKey): ReminderDraft {
  return {
    title: reminder?.title ?? "",
    date: reminder?.date ?? date,
    allDay: reminder?.allDay ?? true,
    time: reminder?.time ?? "09:00",
    note: reminder?.note ?? "",
    instance: reminder?.instance ?? "",
    repeat: reminder?.repeat ?? "none",
  };
}

export function occursOn(reminder: Reminder, day: DayKey): boolean {
  const diff = dayKeyDiff(reminder.date, day);
  if (!Number.isFinite(diff) || diff < 0) return false;
  if (reminder.repeat === "none") return diff === 0;
  return reminder.repeat === "daily" || diff % 7 === 0;
}

export function isCompletedOn(reminder: Reminder, day: DayKey): boolean {
  return reminder.completedDates?.includes(day) ?? false;
}

export function toggleOccurrence(reminder: Reminder, day: DayKey): Reminder {
  if (!isValidDayKey(day) || !occursOn(reminder, day)) return reminder;
  const next = { ...reminder };
  const dates = new Set(reminder.completedDates);
  if (!dates.delete(day)) dates.add(day);
  if (dates.size) next.completedDates = [...dates].sort();
  else delete next.completedDates;
  return next;
}

export function nextOccurrence(reminder: Reminder, from: DayKey): DayKey | null {
  const diff = dayKeyDiff(reminder.date, from);
  if (!Number.isFinite(diff)) return null;
  if (diff <= 0) return reminder.date;
  if (reminder.repeat === "none") return null;
  if (reminder.repeat === "daily" || diff % 7 === 0) return from;
  return addDaysToKey(from, 7 - diff % 7);
}

/** Earliest still-unfinished occurrence, including occurrences missed while the launcher was closed. */
export function pendingOccurrence(reminder: Reminder): DayKey | null {
  const completed = new Set(reminder.completedDates);
  let day: DayKey | null = reminder.date;
  while (day && completed.has(day)) {
    const next: DayKey | null = nextOccurrence(reminder, addDaysToKey(day, 1));
    day = isValidDayKey(next) && next > day ? next : null;
  }
  return day;
}

export function isOverdue(reminder: Reminder, today: DayKey): boolean {
  const pending = pendingOccurrence(reminder);
  return pending !== null && pending < today;
}

export function sortForDay(reminders: Reminder[], day: DayKey): Reminder[] {
  return reminders.filter((reminder) => occursOn(reminder, day)).sort((a, b) => {
    if (a.allDay !== b.allDay) return a.allDay ? -1 : 1;
    return (a.time ?? "99:99").localeCompare(b.time ?? "99:99") || a.createdAt.localeCompare(b.createdAt);
  });
}

export function highlightReminder(
  reminders: Reminder[],
  today: DayKey = todayKey(),
): { reminder: Reminder; day: DayKey; overdue: boolean } | null {
  let result: { reminder: Reminder; day: DayKey; overdue: boolean } | null = null;
  for (const reminder of reminders) {
    const day = pendingOccurrence(reminder);
    if (day && (!result || day < result.day)) result = { reminder, day, overdue: day < today };
  }
  return result;
}
