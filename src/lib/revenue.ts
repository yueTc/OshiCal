import type { LiveRevenueSummary, RevenuePeriod, RevenueWindows } from "../types";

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
  { key: "day", label: "今日收入", tableLabel: "日" },
  { key: "week", label: "本周收入", tableLabel: "周" },
  { key: "month", label: "本月收入", tableLabel: "月" },
  { key: "year", label: "今年收入", tableLabel: "年" },
];

/** 计算 Asia/Shanghai 当天、当周（周一）、当月、当年起点，并返回 UTC ISO 时间。 */
export function chinaRevenueWindows(now = new Date()): RevenueWindows {
  const timestamp = now.getTime();
  if (!Number.isFinite(timestamp)) {
    throw new TypeError("无效的时间");
  }
  const china = new Date(timestamp + CHINA_OFFSET_MS);
  const year = china.getUTCFullYear();
  const month = china.getUTCMonth();
  const date = china.getUTCDate();
  const dayStart = Date.UTC(year, month, date);
  const weekOffset = (china.getUTCDay() + 6) % 7;
  const weekStart = dayStart - weekOffset * DAY_MS;
  const monthStart = Date.UTC(year, month, 1);
  const yearStart = Date.UTC(year, 0, 1);
  return {
    dayFrom: new Date(dayStart - CHINA_OFFSET_MS).toISOString(),
    weekFrom: new Date(weekStart - CHINA_OFFSET_MS).toISOString(),
    monthFrom: new Date(monthStart - CHINA_OFFSET_MS).toISOString(),
    yearFrom: new Date(yearStart - CHINA_OFFSET_MS).toISOString(),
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
