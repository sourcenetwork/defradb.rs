// Folio reading activity: the active-time counter the reader reports, and the lines the strip shows.

/** Reading is counted in whole steps, so a report is never a stream of tiny writes. */
export const STEP_SECONDS = 30;
export const STEP_MS = STEP_SECONDS * 1000;
/** A tab with no page turn and no scroll for this long is not being read. */
export const ACTIVE_MS = 2 * 60 * 1000;

/** A reader's unsent count: whole steps read, pages turned, and what has already gone out. */
export function counter(now = Date.now()) {
  return { steps: 0, pages: 0, sentSteps: 0, sentPages: 0, lastTouch: now, sentAt: 0 };
}

/** A scroll: one of the two things that make the next step count as reading. */
export function touch(c, now = Date.now()) {
  c.lastTouch = now;
}

export function turnPage(c, now = Date.now()) {
  c.pages += 1;
  c.lastTouch = now;
}

/** One tick of the clock; a step counts only while the tab is visible and the reader touched the book lately. */
export function beat(c, now = Date.now(), visible = true) {
  if (!visible || now - c.lastTouch > ACTIVE_MS) return 0;
  c.steps += 1;
  return STEP_SECONDS;
}

/** What the next save carries: every step and page turned since the last one that went out. */
export function pending(c) {
  return {
    seconds: Math.max(0, c.steps - c.sentSteps) * STEP_SECONDS,
    pages: Math.max(0, c.pages - c.sentPages),
  };
}

export function markSent(c, now = Date.now()) {
  c.sentSteps = c.steps;
  c.sentPages = c.pages;
  c.sentAt = now;
}

/** The reader's own calendar day; a day's reading belongs to the day where the reader sat, not the server's. */
export function localDay(now = new Date()) {
  const p = (n) => String(n).padStart(2, "0");
  return `${now.getFullYear()}-${p(now.getMonth() + 1)}-${p(now.getDate())}`;
}

/** Reading time as words, with a day too short to round to a minute still saying so. */
export function minutesLabel(seconds, timeLabel) {
  const s = Math.max(0, Number(seconds ?? 0) || 0);
  if (!s) return "nothing yet";
  return s < 60 ? "under a minute" : timeLabel(s / 60);
}

/** The strip's one line: "Today 24 min · This week 3 h 10 min · 5-day streak". */
export function activityLine(summary, timeLabel) {
  const bits = [`Today ${minutesLabel(summary?.todaySeconds, timeLabel)}`];
  const week = Math.max(0, Number(summary?.weekSeconds ?? 0) || 0);
  if (week) bits.push(`This week ${timeLabel(week / 60)}`);
  const streak = Math.max(0, Number(summary?.streak ?? 0) || 0);
  if (streak > 1) bits.push(`${streak}-day streak`);
  return bits.join(" · ");
}

/** The last seven days as bars, each height a share of the fullest day; the current day is marked. */
export function weekBars(days, today, count = 7) {
  const last = (days ?? []).slice(-count);
  const peak = Math.max(1, ...last.map((d) => Number(d.seconds ?? 0) || 0));
  return last.map((d) => {
    const seconds = Math.max(0, Number(d.seconds ?? 0) || 0);
    return {
      day: String(d.day ?? ""),
      seconds,
      // A day with any reading keeps a visible bar, so a short day never reads as an empty one.
      height: seconds > 0 ? Math.max(6, Math.round((seconds / peak) * 100)) : 0,
      today: String(d.day ?? "") === today,
    };
  });
}
