import assert from "node:assert/strict";
import test from "node:test";
import {
  chinaRevenueWindows,
  defaultRevenueRangeSelection,
  revenueAmount,
} from "../src/lib/revenue.ts";

test("computes Shanghai day, week, month and year boundaries in UTC", () => {
  const windows = chinaRevenueWindows(new Date("2026-12-04T00:30:00.000Z"));
  assert.deepEqual(windows, {
    dayFrom: "2026-12-03T16:00:00.000Z",
    dayTo: "2026-12-04T16:00:00.000Z",
    weekFrom: "2026-11-29T16:00:00.000Z",
    weekTo: "2026-12-06T16:00:00.000Z",
    monthFrom: "2026-11-30T16:00:00.000Z",
    monthTo: "2026-12-31T16:00:00.000Z",
    yearFrom: "2025-12-31T16:00:00.000Z",
    yearTo: "2026-12-31T16:00:00.000Z",
  });
});

test("keeps the Monday week boundary when it crosses into the previous year", () => {
  const windows = chinaRevenueWindows(new Date("2025-12-31T16:30:00.000Z"));
  assert.equal(windows.dayFrom, "2025-12-31T16:00:00.000Z");
  assert.equal(windows.dayTo, "2026-01-01T16:00:00.000Z");
  assert.equal(windows.weekFrom, "2025-12-28T16:00:00.000Z");
  assert.equal(windows.weekTo, "2026-01-04T16:00:00.000Z");
  assert.equal(windows.monthFrom, "2025-12-31T16:00:00.000Z");
  assert.equal(windows.monthTo, "2026-01-31T16:00:00.000Z");
  assert.equal(windows.yearFrom, "2025-12-31T16:00:00.000Z");
  assert.equal(windows.yearTo, "2026-12-31T16:00:00.000Z");
});

test("supports historical day, week and month selections", () => {
  const now = new Date("2026-12-04T00:30:00.000Z");
  const windows = chinaRevenueWindows(now, {
    dayDate: "2025-12-31",
    weekMode: "calendar",
    weekDate: "2025-12-31",
    monthMode: "calendar",
    month: "2025-02",
  });
  assert.equal(windows.dayFrom, "2025-12-30T16:00:00.000Z");
  assert.equal(windows.dayTo, "2025-12-31T16:00:00.000Z");
  assert.equal(windows.weekFrom, "2025-12-28T16:00:00.000Z");
  assert.equal(windows.weekTo, "2026-01-04T16:00:00.000Z");
  assert.equal(windows.monthFrom, "2025-01-31T16:00:00.000Z");
  assert.equal(windows.monthTo, "2025-02-28T16:00:00.000Z");
  assert.equal(windows.yearFrom, "2025-12-31T16:00:00.000Z");
  assert.equal(windows.yearTo, "2026-12-31T16:00:00.000Z");
});

test("supports rolling recent 7-day and 31-day windows including today", () => {
  const now = new Date("2026-12-04T00:30:00.000Z");
  const selection = defaultRevenueRangeSelection(now);
  const windows = chinaRevenueWindows(now, {
    ...selection,
    weekMode: "recent7",
    monthMode: "recent31",
  });
  assert.equal(windows.weekFrom, "2026-11-27T16:00:00.000Z");
  assert.equal(windows.weekTo, "2026-12-04T16:00:00.000Z");
  assert.equal(windows.monthFrom, "2026-11-03T16:00:00.000Z");
  assert.equal(windows.monthTo, "2026-12-04T16:00:00.000Z");
});

test("rejects invalid selected dates", () => {
  const selection = defaultRevenueRangeSelection(new Date("2026-12-04T00:30:00.000Z"));
  assert.throws(
    () => chinaRevenueWindows(new Date("2026-12-04T00:30:00.000Z"), {
      ...selection,
      dayDate: "2026-02-30",
    }),
    /无效的日期/,
  );
});

test("selects the requested revenue period", () => {
  const summary = {
    streamerId: 1,
    streamerName: "主播",
    avatarUrl: "",
    dayCents: 100,
    weekCents: 200,
    monthCents: 300,
    yearCents: 400,
    lastUpdatedAt: null,
  };
  assert.equal(revenueAmount(summary, "day"), 100);
  assert.equal(revenueAmount(summary, "week"), 200);
  assert.equal(revenueAmount(summary, "month"), 300);
  assert.equal(revenueAmount(summary, "year"), 400);
});
