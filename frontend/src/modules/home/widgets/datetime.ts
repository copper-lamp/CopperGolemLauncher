// 小组件共用的本地日期工具。
//
// 契约（docs/模块/开始页/小组件数据契约.md）要求「自然日」一律指**设备本地时区**
// 的 00:00–24:00：内核只存 UTC 毫秒，切日由前端完成。所以这里所有「日」的运算都
// 走 `Date` 的本地取值 / 设值，绝不用 `toISOString().slice(0, 10)`——那是 UTC 日，
// 在东八区会把 00:00–08:00 记到前一天。
//
// 「两个自然日相差几天」用 UTC 的日期分量重算（`Date.UTC(y, m, d)`）：这样夏令时
// 切换日不会因为 23 / 25 小时而算出小数天，结果始终是整数。

const MS_PER_DAY = 86_400_000;

/** 两位补零。 */
function pad2(value: number): string {
  return value < 10 ? `0${value}` : String(value);
}

/** 本地自然日的键（YYYY-MM-DD）。 */
export type DayKey = string;

/** 本地当天 00:00 的时间戳。 */
export function startOfLocalDay(ms: number): number {
  const date = new Date(ms);
  date.setHours(0, 0, 0, 0);
  return date.getTime();
}

/** 下一个本地自然日 00:00 的时间戳。 */
export function startOfNextLocalDay(ms: number): number {
  const date = new Date(ms);
  date.setHours(0, 0, 0, 0);
  date.setDate(date.getDate() + 1);
  return date.getTime();
}

/** 时间戳 → 本地自然日键。 */
export function dayKeyOf(ms: number): DayKey {
  const date = new Date(ms);
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())}`;
}

/** 今天的本地自然日键。 */
export function todayKey(now: number = Date.now()): DayKey {
  return dayKeyOf(now);
}

/** 本地自然日键 → 当天 00:00 的 `Date`（避免 `new Date("YYYY-MM-DD")` 的 UTC 解释）。 */
export function dateOfDayKey(key: DayKey): Date {
  const [year, month, day] = key.split("-").map((part) => Number(part));
  return new Date(year, (month || 1) - 1, day || 1);
}

/** 本地自然日键 → 当天 00:00 的时间戳。 */
export function startOfDayKey(key: DayKey): number {
  return dateOfDayKey(key).getTime();
}

/** 自然日键加减若干天（负数为向前）。 */
export function addDaysToKey(key: DayKey, days: number): DayKey {
  const date = dateOfDayKey(key);
  date.setDate(date.getDate() + days);
  return dayKeyOf(date.getTime());
}

/** 两个自然日相差的天数（`to - from`，整数，可跨夏令时）。 */
export function dayKeyDiff(from: DayKey, to: DayKey): number {
  const [fy, fm, fd] = from.split("-").map(Number);
  const [ty, tm, td] = to.split("-").map(Number);
  return Math.round((Date.UTC(ty, tm - 1, td) - Date.UTC(fy, fm - 1, fd)) / MS_PER_DAY);
}

/** 周一为 0、周日为 6 的星期序号。 */
export function mondayIndex(date: Date): number {
  return (date.getDay() + 6) % 7;
}

/** 包含该时间戳的那一周的周一 00:00。 */
export function startOfWeekMonday(ms: number): number {
  const date = new Date(ms);
  date.setHours(0, 0, 0, 0);
  date.setDate(date.getDate() - mondayIndex(date));
  return date.getTime();
}

/** 自然日键是否为合法日期（回读校验，拒绝 2026-02-31）。 */
export function isValidDayKey(value: unknown): value is DayKey {
  if (typeof value !== "string" || !/^\d{4}-\d{2}-\d{2}$/.test(value)) return false;
  const date = dateOfDayKey(value);
  return dayKeyOf(date.getTime()) === value;
}

/** 按当前语言格式化自然日（不含时间）。 */
export function formatDayKey(
  key: DayKey,
  locale: string,
  options: Intl.DateTimeFormatOptions = { year: "numeric", month: "long", day: "numeric" },
): string {
  try {
    return new Intl.DateTimeFormat(locale, options).format(dateOfDayKey(key));
  } catch {
    return key;
  }
}

/** 按当前语言格式化月名（用于月历标题）。 */
export function formatMonth(year: number, month: number, locale: string): string {
  try {
    return new Intl.DateTimeFormat(locale, { year: "numeric", month: "long" }).format(
      new Date(year, month, 1),
    );
  } catch {
    return `${year}-${pad2(month + 1)}`;
  }
}

/** 按当前语言格式化时间点（用于提醒时间）。 */
export function formatTimeOfDay(time: string, locale: string): string {
  const [hours, minutes] = time.split(":").map(Number);
  if (!Number.isFinite(hours) || !Number.isFinite(minutes)) return time;
  const date = new Date(2000, 0, 1, hours, minutes, 0, 0);
  try {
    return new Intl.DateTimeFormat(locale, { hour: "2-digit", minute: "2-digit" }).format(date);
  } catch {
    return time;
  }
}

/** 按当前语言取「星期几」窄标签（周一为 0）。 */
export function formatWeekdayNarrow(index: number, locale: string): string {
  // 2024-01-01 是周一，用它做基准偏移，避免依赖当前日期。
  const date = new Date(2024, 0, 1 + index);
  try {
    return new Intl.DateTimeFormat(locale, { weekday: "narrow" }).format(date);
  } catch {
    return "";
  }
}

/** 分钟数 → 按语言分组的整数（Intl）。 */
export function formatCount(value: number, locale: string): string {
  try {
    return new Intl.NumberFormat(locale).format(value);
  } catch {
    return String(value);
  }
}
