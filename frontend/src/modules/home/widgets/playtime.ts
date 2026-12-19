// 游玩时长的前端聚合。
//
// 内核只给「与 [from, to) 相交的会话」（UTC 毫秒），按自然日 / 按实例的全部切分
// 都在这里完成，见 docs/模块/开始页/小组件数据契约.md 的「前端聚合规则」：
// - 会话跨本地午夜时拆到两天；
// - 同一实例的同一天若有多条会话重叠（并行启动等），先合并到并集区间再计时，
//   不能把重叠段重复累计；
// - 当天总时长 = 各实例之和（不同实例之间不去重，这是契约明确的语义）；
// - 输出秒数四舍五入到整数秒。
//
// 这里全部是纯函数：输入会话与范围，输出按日 / 按实例的聚合结果，便于在组件里
// 缓存与单独推理。

import type { PlaySession } from "../../../api/home";

import {
  dayKeyOf,
  startOfNextLocalDay,
  type DayKey,
} from "./datetime";

/** 一个区间（毫秒，半开区间 `[start, end)`）。 */
interface Interval {
  start: number;
  end: number;
}

/** 某天某实例的时长（秒）。 */
export interface DayInstanceTotal {
  instance: string;
  seconds: number;
}

/** 某一天的聚合结果。 */
export interface DayTotal {
  key: DayKey;
  seconds: number;
  instances: DayInstanceTotal[];
}

/** 某实例在某个日期范围内的汇总。 */
export interface InstanceTotal {
  instance: string;
  seconds: number;
}

/** 区间并集的总时长（毫秒）；重叠部分只计一次。 */
function unionMs(intervals: Interval[]): number {
  if (intervals.length === 0) return 0;
  const sorted = [...intervals].sort((a, b) => a.start - b.start);
  let total = 0;
  let cursorStart = sorted[0].start;
  let cursorEnd = sorted[0].end;
  for (let index = 1; index < sorted.length; index += 1) {
    const current = sorted[index];
    if (current.start > cursorEnd) {
      total += cursorEnd - cursorStart;
      cursorStart = current.start;
      cursorEnd = current.end;
      continue;
    }
    if (current.end > cursorEnd) cursorEnd = current.end;
  }
  return total + (cursorEnd - cursorStart);
}

/** 把一条会话裁到 `[from, to)` 内；无交集返回 null。 */
function clip(session: PlaySession, from: number, to: number): Interval | null {
  const start = Math.max(session.started_ms, from);
  const end = Math.min(session.ended_ms, to);
  return end > start ? { start, end } : null;
}

/**
 * 按本地自然日聚合 `[fromMs, toMs)` 内的会话。
 *
 * 返回的 Map 只包含**确实有记录**的日期；「未记录」与「记录为 0 秒」由调用方
 * 用 `first_seen_ms` 与日期范围自行区分（0 秒的日期不会出现在这里）。
 */
export function aggregateByDay(
  sessions: PlaySession[],
  fromMs: number,
  toMs: number,
): Map<DayKey, DayTotal> {
  const dayIntervals = new Map<DayKey, Map<string, Interval[]>>();
  for (const session of sessions) {
    const clipped = clip(session, fromMs, toMs);
    if (!clipped) continue;
    let cursor = clipped.start;
    while (cursor < clipped.end) {
      const nextMidnight = startOfNextLocalDay(cursor);
      const segmentEnd = Math.min(clipped.end, nextMidnight);
      const key = dayKeyOf(cursor);
      let byInstance = dayIntervals.get(key);
      if (!byInstance) {
        byInstance = new Map();
        dayIntervals.set(key, byInstance);
      }
      const list = byInstance.get(session.instance);
      if (list) list.push({ start: cursor, end: segmentEnd });
      else byInstance.set(session.instance, [{ start: cursor, end: segmentEnd }]);
      cursor = segmentEnd;
    }
  }

  const result = new Map<DayKey, DayTotal>();
  for (const [key, byInstance] of dayIntervals) {
    const instances: DayInstanceTotal[] = [];
    let total = 0;
    for (const [instance, intervals] of byInstance) {
      const seconds = Math.round(unionMs(intervals) / 1000);
      if (seconds <= 0) continue;
      instances.push({ instance, seconds });
      total += seconds;
    }
    instances.sort((a, b) => b.seconds - a.seconds || a.instance.localeCompare(b.instance));
    result.set(key, { key, seconds: total, instances });
  }
  return result;
}

/** 按实例汇总 `[fromMs, toMs)` 内的时长（同一实例的重叠会话去重）。 */
export function aggregateByInstance(
  sessions: PlaySession[],
  fromMs: number,
  toMs: number,
): InstanceTotal[] {
  const byInstance = new Map<string, Interval[]>();
  for (const session of sessions) {
    const clipped = clip(session, fromMs, toMs);
    if (!clipped) continue;
    const list = byInstance.get(session.instance);
    if (list) list.push(clipped);
    else byInstance.set(session.instance, [clipped]);
  }
  const totals: InstanceTotal[] = [];
  for (const [instance, intervals] of byInstance) {
    const seconds = Math.round(unionMs(intervals) / 1000);
    if (seconds <= 0) continue;
    totals.push({ instance, seconds });
  }
  totals.sort((a, b) => b.seconds - a.seconds || a.instance.localeCompare(b.instance));
  return totals;
}

/**
 * 热力图的日期范围：`today` 所在周的周一往前推 `weeks - 1` 周，到明天 00:00。
 *
 * 返回的 `dayKeys` 是「列优先」的：先第 1 周的周一…周日，再第 2 周，便于网格按
 * `grid-auto-flow: column` 排列。
 */
export function heatmapRange(
  weeks: number,
  today: DayKey,
): { dayKeys: DayKey[]; fromMs: number; toMs: number; weekStarts: DayKey[] } {
  // 用本地日期分量重算，避免 `new Date("YYYY-MM-DD")` 的 UTC 解释。
  const [year, month, day] = today.split("-").map(Number);
  const localToday = new Date(year, (month || 1) - 1, day || 1);
  const mondayOffset = (localToday.getDay() + 6) % 7;
  const firstMonday = new Date(localToday);
  firstMonday.setDate(firstMonday.getDate() - mondayOffset - (weeks - 1) * 7);
  firstMonday.setHours(0, 0, 0, 0);

  const dayKeys: DayKey[] = [];
  const weekStarts: DayKey[] = [];
  for (let week = 0; week < weeks; week += 1) {
    const weekStart = new Date(firstMonday);
    weekStart.setDate(weekStart.getDate() + week * 7);
    weekStarts.push(dayKeyOf(weekStart.getTime()));
    for (let day = 0; day < 7; day += 1) {
      const date = new Date(weekStart);
      date.setDate(date.getDate() + day);
      dayKeys.push(dayKeyOf(date.getTime()));
    }
  }
  const fromMs = firstMonday.getTime();
  const tomorrow = new Date(localToday);
  tomorrow.setDate(tomorrow.getDate() + 1);
  tomorrow.setHours(0, 0, 0, 0);
  return { dayKeys, fromMs, toMs: tomorrow.getTime(), weekStarts };
}

/** 时长（秒）→ 5 档色阶：0 分钟 / <30 / 30–59 / 1–2 小时 / ≥2 小时。 */
export function durationLevel(seconds: number): 0 | 1 | 2 | 3 | 4 {
  if (seconds <= 0) return 0;
  if (seconds < 30 * 60) return 1;
  if (seconds < 60 * 60) return 2;
  if (seconds < 2 * 60 * 60) return 3;
  return 4;
}

/** 翻译函数签名（与 `useI18n().t` 一致），只取本文件需要的部分。 */
export type Translate = (key: string, params?: Record<string, string | number>) => string;

/**
 * 时长文案（按当前语言格式化数字，单位词走 i18n）。
 *
 * 显示精度到分钟：不足 1 分钟单独给一句「不到 1 分钟」，0 秒给「0 分钟」。
 */
export function formatDuration(seconds: number, locale: string, t: Translate): string {
  const safe = Math.max(0, Math.round(seconds));
  if (safe === 0) return t("module.home.widget.playtime.duration_zero");
  const minutes = Math.round(safe / 60);
  if (minutes < 1) return t("module.home.widget.playtime.duration_under_minute");
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  const format = (value: number) => {
    try {
      return new Intl.NumberFormat(locale).format(value);
    } catch {
      return String(value);
    }
  };
  if (hours === 0) {
    return t("module.home.widget.playtime.duration_minutes", { minutes: format(minutes) });
  }
  if (rest === 0) {
    return t("module.home.widget.playtime.duration_hours", { hours: format(hours) });
  }
  return t("module.home.widget.playtime.duration_hours_minutes", {
    hours: format(hours),
    minutes: format(rest),
  });
}
