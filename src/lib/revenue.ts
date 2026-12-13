import type { LiveRevenueSummary, RevenuePeriod, RevenueRangeSelection, RevenueWindows } from "../types";

const CHINA_OFFSET_MS = 8 * 60 * 60 * 1000;
const DAY_MS = 24 * 60 * 60 * 1000;
const REVENUE_FORMATTER = new Intl.NumberFormat("zh-CN", {
  style: "currency",
  currency: "CNY",
  minimumFractionDigits: 0,
  maximumFractionDigits: 2,
});

export const REVENUE_PERIODS: ReadonlyArray<{
  key: RevenuePeriod;
  label: string;
  tableLabel: string;
}> = [
  { key: "day", label: "单日收入", tableLabel: "单日" },
  { key: "week", label: "周收入", tableLabel: "周" },
  { key: "month", label: "月收入", tableLabel: "月" },
  { key: "year", label: "年收入", tableLabel: "年" },
];

function chinaClock(now: Date): Date {
  const timestamp = now.getTime();
  if (!Number.isFinite(timestamp)) {
    throw new TypeError("无效的时间");
  }
  return new Date(timestamp + CHINA_OFFSET_MS);
}

function pad2(value: number): string {
  return String(value).padStart(2, "0");
}

/** 返回北京时间日期键 YYYY-MM-DD。 */
export function chinaDateKey(now = new Date()): string {
  const china = chinaClock(now);
  return `${china.getUTCFullYear()}-${pad2(china.getUTCMonth() + 1)}-${pad2(china.getUTCDate())}`;
}

/** 返回北京时间月份键 YYYY-MM。 */
export function chinaMonthKey(now = new Date()): string {
  const china = chinaClock(now);
  return `${china.getUTCFullYear()}-${pad2(china.getUTCMonth() + 1)}`;
}

/** 默认选择今天、当前自然周、当前自然月；每一项都可独立调整。 */
export function defaultRevenueRangeSelection(now = new Date()): RevenueRangeSelection {
  return {
    dayDate: chinaDateKey(now),
    weekMode: "calendar",
    weekDate: chinaDateKey(now),
    monthMode: "calendar",
    month: chinaMonthKey(now),
  };
}

function parseChinaDate(value: string): number {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(value);
  if (!match) {
    throw new TypeError("日期格式应为 YYYY-MM-DD");
  }
  const year = Number(match[1]);
  const month = Number(match[2]);
  const day = Number(match[3]);
  const timestamp = Date.UTC(year, month - 1, day);
  const parsed = new Date(timestamp);
  if (
    parsed.getUTCFullYear() !== year
    || parsed.getUTCMonth() !== month - 1
    || parsed.getUTCDate() !== day
  ) {
    throw new TypeError("无效的日期");
  }
  return timestamp;
}

function parseChinaMonth(value: string): number {
  const match = /^(\d{4})-(\d{2})$/.exec(value);
  if (!match) {
    throw new TypeError("月份格式应为 YYYY-MM");
  }
  const year = Number(match[1]);
  const month = Number(match[2]);
  if (month < 1 || month > 12) {
    throw new TypeError("无效的月份");
  }
  return Date.UTC(year, month - 1, 1);
}

function toUtcIso(chinaMidnight: number): string {
  return new Date(chinaMidnight - CHINA_OFFSET_MS).toISOString();
}

/** 计算四个周期的 [from, to) UTC 区间；年收入固定为当前自然年。 */
export function chinaRevenueWindows(
  now = new Date(),
  selection: RevenueRangeSelection = defaultRevenueRangeSelection(now),
): RevenueWindows {
  const china = chinaClock(now);
  const today = Date.UTC(
    china.getUTCFullYear(),
    china.getUTCMonth(),
    china.getUTCDate(),
  );
  const currentYear = china.getUTCFullYear();

  const dayStart = parseChinaDate(selection.dayDate);
  const dayEnd = dayStart + DAY_MS;

  let weekStart: number;
  let weekEnd: number;
  if (selection.weekMode === "recent7") {
    weekStart = today - 6 * DAY_MS;
    weekEnd = today + DAY_MS;
  } else {
    const weekAnchor = parseChinaDate(selection.weekDate);
    const weekOffset = (new Date(weekAnchor).getUTCDay() + 6) % 7;
    weekStart = weekAnchor - weekOffset * DAY_MS;
    weekEnd = weekStart + 7 * DAY_MS;
  }

  let monthStart: number;
  let monthEnd: number;
  if (selection.monthMode === "recent31") {
    monthStart = today - 30 * DAY_MS;
    monthEnd = today + DAY_MS;
  } else {
    monthStart = parseChinaMonth(selection.month);
    const monthDate = new Date(monthStart);
    monthEnd = Date.UTC(monthDate.getUTCFullYear(), monthDate.getUTCMonth() + 1, 1);
  }

  const yearStart = Date.UTC(currentYear, 0, 1);
  const yearEnd = Date.UTC(currentYear + 1, 0, 1);

  return {
    dayFrom: toUtcIso(dayStart),
    dayTo: toUtcIso(dayEnd),
    weekFrom: toUtcIso(weekStart),
    weekTo: toUtcIso(weekEnd),
    monthFrom: toUtcIso(monthStart),
    monthTo: toUtcIso(monthEnd),
    yearFrom: toUtcIso(yearStart),
    yearTo: toUtcIso(yearEnd),
  };
}

export function revenueAmount(summary: LiveRevenueSummary, period: RevenuePeriod): number {
  switch (period) {
    case "day":
      return summary.dayCents;
    case "week":
      return summary.weekCents;
    case "month":
      return summary.monthCents;
    case "year":
      return summary.yearCents;
  }
}

export function formatRevenue(cents: number): string {
  return REVENUE_FORMATTER.format(Math.max(0, cents) / 100);
}
