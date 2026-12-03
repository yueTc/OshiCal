import assert from "node:assert/strict";
import test from "node:test";
import { chinaRevenueWindows, revenueAmount } from "../src/lib/revenue.ts";

test("computes Shanghai day, week, month and year boundaries in UTC", () => {
  const windows = chinaRevenueWindows(new Date("2026-12-04T00:30:00.000Z"));
  assert.deepEqual(windows, {
    dayFrom: "2026-12-03T16:00:00.000Z",
    weekFrom: "2026-11-29T16:00:00.000Z",
    monthFrom: "2026-11-30T16:00:00.000Z",
    yearFrom: "2025-12-31T16:00:00.000Z",
  });
});

test("keeps the Monday week boundary when it crosses into the previous year", () => {
  const windows = chinaRevenueWindows(new Date("2025-12-31T16:30:00.000Z"));
  assert.equal(windows.dayFrom, "2025-12-31T16:00:00.000Z");
  assert.equal(windows.weekFrom, "2025-12-28T16:00:00.000Z");
  assert.equal(windows.monthFrom, "2025-12-31T16:00:00.000Z");
  assert.equal(windows.yearFrom, "2025-12-31T16:00:00.000Z");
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
