/**
 * 时间与文本格式化。
 *
 * 只用原生 `Intl.DateTimeFormat`（不引 date-fns），全部按浏览器本地时区展示；
 * 服务端时间一律 RFC3339 UTC（带 `Z` 或偏移），因此这里只做「解析 → 本地渲染」。
 */

const dateTimeFormatter = new Intl.DateTimeFormat("zh-CN", {
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

const fullDateTimeFormatter = new Intl.DateTimeFormat("zh-CN", {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
  second: "2-digit",
  hour12: false,
});

const dateFormatter = new Intl.DateTimeFormat("zh-CN", {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
});

const timeFormatter = new Intl.DateTimeFormat("zh-CN", {
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

const weekdayFormatter = new Intl.DateTimeFormat("zh-CN", { weekday: "short" });

const relativeFormatter = new Intl.RelativeTimeFormat("zh-CN", { numeric: "auto" });

/** 解析服务端时间；非法值返回 `null`，调用方自行兜底。 */
export function parseTime(value: string | null | undefined): Date | null {
  if (!value) return null;
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : date;
}

/** `2026-12-06 21:30` */
export function formatDateTime(value: string | null | undefined): string {
  const date = parseTime(value);
  return date ? dateTimeFormatter.format(date) : "—";
}

/** `2026-12-06 21:30:05` */
export function formatFullDateTime(value: string | null | undefined): string {
  const date = parseTime(value);
  return date ? fullDateTimeFormatter.format(date) : "—";
}

/** `2026-12-06` */
export function formatDate(value: string | null | undefined): string {
  const date = parseTime(value);
  return date ? dateFormatter.format(date) : "—";
}

/** `21:30` */
export function formatTime(value: string | null | undefined): string {
  const date = parseTime(value);
  return date ? timeFormatter.format(date) : "—";
}

/** `12-06 周六` —— 日程分组标题用。 */
export function formatDayLabel(value: Date | string): string {
  const date = typeof value === "string" ? parseTime(value) : value;
  if (!date) return "—";
  return `${String(date.getMonth() + 1).padStart(2, "0")}-${String(date.getDate()).padStart(
    2,
    "0",
  )} ${weekdayFormatter.format(date)}`;
}

/** 本地日期键 `2026-12-06`，用于按天分组。 */
export function localDayKey(value: Date | string): string {
  const date = typeof value === "string" ? parseTime(value) : value;
  if (!date) return "";
  return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-${String(
    date.getDate(),
  ).padStart(2, "0")}`;
}

/** `3 分钟前` / `2 天后`；超过 30 天退回绝对时间。 */
export function formatRelative(value: string | null | undefined): string {
  const date = parseTime(value);
  if (!date) return "—";
  const deltaSeconds = Math.round((date.getTime() - Date.now()) / 1000);
  const absolute = Math.abs(deltaSeconds);
  if (absolute > 60 * 60 * 24 * 30) return formatDate(value);
  if (absolute < 60) return relativeFormatter.format(deltaSeconds, "second");
  if (absolute < 60 * 60) return relativeFormatter.format(Math.round(deltaSeconds / 60), "minute");
  if (absolute < 60 * 60 * 24) return relativeFormatter.format(Math.round(deltaSeconds / 3600), "hour");
  return relativeFormatter.format(Math.round(deltaSeconds / 86400), "day");
}

/**
 * RFC3339 → `<input type="datetime-local">` 的值（本地时区，精确到分钟）。
 * 无值返回空串，避免受控组件出现 `undefined`。
 */
export function toDateTimeLocal(value: string | null | undefined): string {
  const date = parseTime(value);
  if (!date) return "";
  const offset = date.getTimezoneOffset() * 60_000;
  return new Date(date.getTime() - offset).toISOString().slice(0, 16);
}

/** `<input type="datetime-local">` → RFC3339 UTC；空值返回 `null`。 */
export function fromDateTimeLocal(value: string): string | null {
  if (!value) return null;
  const date = new Date(value);
  return Number.isNaN(date.getTime()) ? null : date.toISOString();
}

/** 截断长文本，用于表格单元格。 */
export function truncate(value: string, max = 80): string {
  if (value.length <= max) return value;
  return `${value.slice(0, max)}…`;
}

/** 数字加千分位。 */
export function formatNumber(value: number): string {
  return new Intl.NumberFormat("zh-CN").format(value);
}
