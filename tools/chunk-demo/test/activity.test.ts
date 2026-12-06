import { test } from "node:test";
import assert from "node:assert/strict";
import {
  activitySummary,
  addSession,
  dayOf,
  dayShift,
  dayTotals,
  joinBooks,
  splitBooks,
  streakCount,
  type DayRow,
} from "../lib/activity.ts";
import { ACTIVE_MS, activityLine, beat, counter, localDay, markSent, minutesLabel, pending, STEP_SECONDS, touch, turnPage, weekBars } from "../ui/app/activity.js";

const at = (iso: string) => new Date(iso);

/** A day row as the server reads it out of DefraDB, with every field the strip uses. */
const row = (device: string, day: string, seconds: number, pages = 0, books = ""): DayRow => ({
  _docID: `${device}-${day}`,
  device,
  day,
  seconds,
  pages,
  books,
});

/** A stand-in for store.js `timeLabel`, so the words are checkable without the page. */
const label = (m: number) => `now + ${Math.round(m)} min`;

test("a day's first save writes the whole row and a later save adds to it", () => {
  const first = addSession(null, { device: "phone", day: "2024-05-06", seconds: 30, pages: 1, book: "b1" }, at("2024-05-06T10:00:00Z"));
  assert.equal(first.device, "phone");
  assert.equal(first.day, "2024-05-06");
  assert.equal(first.seconds, 30);
  assert.equal(first.pages, 1);
  assert.equal(first.books, "b1");
  assert.equal(first.updatedAt, "2024-05-06T10:00:00.000Z");
  const again = addSession(
    { ...first, seconds: 30 },
    { device: "phone", day: "2024-05-06", seconds: 60, pages: 2, book: "b2" },
    at("2024-05-06T10:05:00Z"),
  );
  assert.equal(again.seconds, 90);
  assert.equal(again.pages, 3);
  // Two books in one day, each once, in the order they were first read.
  assert.equal(again.books, "b1,b2");
  assert.equal(again.updatedAt, "2024-05-06T10:05:00.000Z");
});

test("a row keeps its own device and day, and a save with nothing usable writes zeroes", () => {
  const held = addSession(
    { device: "db0", day: "2024-01-01", seconds: 20, pages: 1, books: "b1" },
    { device: "phone", day: "2024-01-02", seconds: 0, pages: 0 },
  );
  assert.equal(held.device, "db0");
  assert.equal(held.day, "2024-01-01");
  assert.equal(held.seconds, 20);
  assert.equal(held.pages, 1);
  assert.equal(held.books, "b1");
  // A stray count is never negative and never a fraction.
  const odd = addSession({ seconds: -40, pages: 2.6 }, { device: "db0", day: "2024-01-03", seconds: 12.4, pages: -3 });
  assert.equal(odd.seconds, 12);
  assert.equal(odd.pages, 3);
});

test("a day's book list splits, trims and joins without repeats", () => {
  assert.deepEqual(splitBooks(" b1 , b2 ,, b1 "), ["b1", "b2", "b1"]);
  assert.deepEqual(splitBooks(null), []);
  assert.deepEqual(splitBooks(""), []);
  assert.equal(joinBooks(["b1", " b2 ", "b1", "", null as unknown as string]), "b1,b2");
  assert.equal(joinBooks([]), "");
  // A save carries the book it read, and a day of one book is not repeated.
  const one = addSession({ books: "b1" }, { device: "db0", day: "2024-01-01", seconds: 30, pages: 1, book: "b1" });
  assert.equal(one.books, "b1");
});

test("the local day is the reader's calendar day, and a shifted day never skips or repeats", () => {
  assert.equal(dayOf(new Date(2024, 0, 9, 23, 30)), "2024-01-09");
  assert.equal(dayOf(new Date(2024, 11, 31, 0, 1)), "2024-12-31");
  assert.equal(localDay(new Date(2024, 6, 4, 12, 0)), "2024-07-04");
  // A month end and a leap day are the two places a hand-rolled shift goes wrong.
  assert.equal(dayShift("2024-03-01", -1), "2024-02-29");
  assert.equal(dayShift("2024-02-29", 1), "2024-03-01");
  assert.equal(dayShift("2024-12-31", 1), "2025-01-01");
  assert.equal(dayShift("2024-01-01", -1), "2023-12-31");
});

test("a streak counts back over gaps' edges, from today or from yesterday while today is empty", () => {
  const days = ["2024-05-06", "2024-05-05", "2024-05-04", "2024-05-01"];
  assert.equal(streakCount(days, "2024-05-06"), 3);
  // Nothing yet today does not end a streak that ran through yesterday.
  assert.equal(streakCount(days, "2024-05-07"), 3);
  // Two days off ends it, since a habit needs a day in a row.
  assert.equal(streakCount(days, "2024-05-08"), 0);
  assert.equal(streakCount([], "2024-05-06"), 0);
  assert.equal(streakCount(["2024-05-06"], "2024-05-06"), 1);
});

test("the window draws every day, gaps as empty days, and sums the devices of a day", () => {
  const rows = [
    row("db0", "2024-05-06", 600, 4, "b1"),
    row("phone", "2024-05-06", 300, 2, "b2"),
    row("db0", "2024-05-04", 120, 1),
    // Outside the window or not a day at all, so it is left out.
    row("db0", "2024-04-01", 900, 5),
    { device: "db0", day: "not-a-day", seconds: 900 },
  ];
  const days = dayTotals(rows, "2024-05-06", 3);
  assert.deepEqual(days.map((d) => d.day), ["2024-05-04", "2024-05-05", "2024-05-06"]);
  assert.deepEqual(days.map((d) => d.seconds), [120, 0, 900]);
  assert.deepEqual(days.map((d) => d.pages), [1, 0, 6]);
  const today = days[2];
  assert.deepEqual(today.devices, [
    { device: "db0", seconds: 600, pages: 4 },
    { device: "phone", seconds: 300, pages: 2 },
  ]);
  // A day nobody read is still a day, with an empty split.
  assert.deepEqual(days[1].devices, []);
});

test("the strip reports today, the last seven days and a streak over the whole window", () => {
  const rows = [
    row("db0", "2024-05-06", 620),
    row("db0", "2024-05-05", 300),
    row("phone", "2024-05-04", 120),
    row("db0", "2024-05-03", 90),
    row("db0", "2024-05-01", 240),
    row("db0", "2024-04-20", 300),
  ];
  const s = activitySummary(rows, "2024-05-06", 30);
  assert.equal(s.today, "2024-05-06");
  assert.equal(s.todaySeconds, 620);
  // The week is the last seven days ending today, so the gap on the 2nd is a zero.
  assert.equal(s.weekSeconds, 620 + 300 + 120 + 90 + 240);
  assert.equal(s.seconds, 620 + 300 + 120 + 90 + 240 + 300);
  // The 3rd, 4th, 5th and 6th are four days running; the 2nd is missing.
  assert.equal(s.streak, 4);
  assert.equal(s.days.length, 30);
});

test("an empty library says nothing rather than a zero", () => {
  const s = activitySummary([], "2024-05-06", 7);
  assert.equal(s.todaySeconds, 0);
  assert.equal(s.weekSeconds, 0);
  assert.equal(s.seconds, 0);
  assert.equal(s.streak, 0);
  assert.equal(s.days.length, 7);
  assert.equal(activityLine(s, label), "Today nothing yet");
});

test("the strip's line names today, the week and the streak, and drops the parts that say nothing", () => {
  // The line takes seconds, so 24 minutes of reading arrives as 1440.
  assert.equal(activityLine({ todaySeconds: 0, weekSeconds: 0, streak: 0 }, label), "Today nothing yet");
  assert.equal(activityLine({ todaySeconds: 1440, weekSeconds: 0, streak: 0 }, label), "Today now + 24 min");
  assert.equal(
    activityLine({ todaySeconds: 1440, weekSeconds: 11400, streak: 5 }, label),
    "Today now + 24 min · This week now + 190 min · 5-day streak",
  );
  // One day in a row is not a streak worth saying.
  assert.equal(activityLine({ todaySeconds: 0, weekSeconds: 3600, streak: 1 }, label), "Today nothing yet · This week now + 60 min");
});

test("a length of reading time says so, even under a minute", () => {
  const hours = (m: number) => (m < 60 ? `${Math.round(m)} min` : `${Math.floor(m / 60)} h ${Math.round(m % 60)} min`);
  assert.equal(minutesLabel(0, hours), "nothing yet");
  assert.equal(minutesLabel(30, hours), "under a minute");
  assert.equal(minutesLabel(60, hours), "1 min");
  assert.equal(minutesLabel(1200, hours), "20 min");
  assert.equal(minutesLabel(11400, hours), "3 h 10 min");
  // A bad number is no reading rather than a NaN on the page.
  assert.equal(minutesLabel("nonsense", hours), "nothing yet");
});

test("the last seven days are bars, the fullest day at full height and today marked", () => {
  const days = ["2024-05-01", "2024-05-02", "2024-05-03", "2024-05-04", "2024-05-05", "2024-05-06", "2024-05-07", "2024-05-08"]
    .map((day, i) => ({ day, seconds: [0, 0, 0, 600, 0, 300, 0, 120][i] }));
  const bars = weekBars(days, "2024-05-08", 7);
  // The window ends at the newest day, so the oldest bar falls off the row.
  assert.deepEqual(bars.map((b) => b.day), ["2024-05-02", "2024-05-03", "2024-05-04", "2024-05-05", "2024-05-06", "2024-05-07", "2024-05-08"]);
  assert.deepEqual(bars.map((b) => b.seconds), [0, 0, 600, 0, 300, 0, 120]);
  assert.deepEqual(bars.map((b) => b.height), [0, 0, 100, 0, 50, 0, 20]);
  assert.deepEqual(bars.map((b) => b.today), [false, false, false, false, false, false, true]);
  // A day with any reading keeps a bar tall enough to see.
  const small = weekBars([{ day: "2024-05-08", seconds: 5 }, { day: "2024-05-09", seconds: 6000 }], "2024-05-08");
  assert.deepEqual(small.map((b) => b.height), [6, 100]);
  // No days at all draws no bar rather than dividing by zero.
  assert.deepEqual(weekBars([], "2024-05-08"), []);
});

test("a step counts only while the tab is visible and the reader touched the book lately", () => {
  const t0 = 1_700_000_000_000;
  const c = counter(t0);
  // Nothing touched in two minutes is a tab left open, not reading.
  assert.equal(beat(c, t0 + ACTIVE_MS + 1, true), 0);
  assert.equal(c.steps, 0);
  touch(c, t0 + ACTIVE_MS + 1);
  assert.equal(beat(c, t0 + ACTIVE_MS + 2, true), STEP_SECONDS);
  assert.equal(c.steps, 1);
  // A hidden tab counts nothing, even right after a touch.
  assert.equal(beat(c, t0 + ACTIVE_MS + 3, false), 0);
  assert.equal(c.steps, 1);
  // A page turn is reading, so it keeps the steps coming without a scroll.
  turnPage(c, t0 + ACTIVE_MS + 4);
  assert.equal(beat(c, t0 + ACTIVE_MS + 5, true), STEP_SECONDS);
  assert.equal(c.steps, 2);
  assert.equal(c.pages, 1);
});

test("a save carries what the last one did not, and a sent save leaves nothing behind", () => {
  const t0 = 1_700_000_000_000;
  const c = counter(t0);
  assert.deepEqual(pending(c), { seconds: 0, pages: 0 });
  for (let i = 0; i < 2; i++) {
    touch(c, t0 + i);
    beat(c, t0 + i, true);
  }
  turnPage(c, t0 + 3);
  assert.deepEqual(pending(c), { seconds: 2 * STEP_SECONDS, pages: 1 });
  markSent(c, t0 + 4);
  assert.deepEqual(pending(c), { seconds: 0, pages: 0 });
  assert.equal(c.sentAt, t0 + 4);
  // More reading after a save is exactly what the next save carries.
  touch(c, t0 + 5);
  beat(c, t0 + 5, true);
  turnPage(c, t0 + 6);
  turnPage(c, t0 + 7);
  assert.deepEqual(pending(c), { seconds: STEP_SECONDS, pages: 2 });
});
