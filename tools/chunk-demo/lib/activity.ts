import { gqlData } from "./defra.ts";

/** A device's reading on one local day: one document per (device, day), so only that device writes it. */
export interface DayRow {
  _docID?: string;
  device?: string | null;
  day?: string | null;
  seconds?: number | null;
  pages?: number | null;
  books?: string | null;
  updatedAt?: string | null;
}

/** A stretch of reading a save asks to add to its day. */
export interface Session {
  device: string;
  day: string;
  seconds: number;
  pages: number;
  book?: string;
}

/** The fields a day row is written with. */
export interface DayWrite {
  device: string;
  day: string;
  seconds: number;
  pages: number;
  books: string;
  updatedAt: string;
}

/** One day summed over every device, with the per-device split beside it. */
export interface DayTotal {
  day: string;
  seconds: number;
  pages: number;
  devices: { device: string; seconds: number; pages: number }[];
}

export interface Summary {
  today: string;
  todaySeconds: number;
  todayPages: number;
  weekSeconds: number;
  /** The whole window, so a strip hides itself with one number. */
  seconds: number;
  streak: number;
  days: DayTotal[];
}

const DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const MAX_DAY_SECONDS = 86400;
const MAX_WINDOW = 366;

export const isDay = (raw: unknown): boolean => DAY_RE.test(String(raw ?? ""));

/** The local calendar day a moment falls on. */
export function dayOf(d: Date = new Date()): string {
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

const pad = (n: number) => String(n).padStart(2, "0");

/** The day `n` days from `day`; UTC arithmetic, so a clock change cannot skip or repeat one. */
export function dayShift(day: string, n: number): string {
  const [y, m, d] = day.split("-").map(Number);
  const t = new Date(Date.UTC(y, m - 1, d + n));
  return `${t.getUTCFullYear()}-${pad(t.getUTCMonth() + 1)}-${pad(t.getUTCDate())}`;
}

/** The docIDs a day was read in; a comma string because a day holds a handful of books, not a list to merge. */
export const splitBooks = (raw: unknown): string[] =>
  String(raw ?? "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);

/** The books of a day, each once, in the order they were first read. */
export const joinBooks = (ids: Iterable<string>): string => {
  const seen = new Set<string>();
  for (const id of ids) {
    const clean = String(id ?? "").trim();
    if (clean) seen.add(clean);
  }
  return [...seen].join(",");
};

const count = (raw: unknown, cap = MAX_DAY_SECONDS): number =>
  Math.min(cap, Math.max(0, Math.round(Number(raw ?? 0) || 0)));

/** The row with a stretch of reading added to it; a day's first save writes the whole row. */
export function addSession(row: Partial<DayRow> | null | undefined, session: Session, now: Date = new Date()): DayWrite {
  const held = row ?? {};
  return {
    device: String(held.device ?? session.device),
    day: String(held.day ?? session.day),
    seconds: count(held.seconds) + count(session.seconds),
    pages: count(held.pages) + count(session.pages),
    books: joinBooks([...splitBooks(held.books), session.book ?? ""]),
    updatedAt: now.toISOString(),
  };
}

/** Days read in a row, ending today or — while today has none yet — yesterday. */
export function streakCount(days: Iterable<string>, today: string): number {
  const read = days instanceof Set ? (days as Set<string>) : new Set(days);
  let at = read.has(today) ? today : dayShift(today, -1);
  let n = 0;
  while (read.has(at)) {
    n++;
    at = dayShift(at, -1);
  }
  return n;
}

/** Every day of the window, gaps included, so a bar row draws an empty bar rather than closing the gap. */
export function dayTotals(rows: DayRow[], today: string, days = 30): DayTotal[] {
  const span = Math.min(MAX_WINDOW, Math.max(1, Math.round(Number(days) || 30)));
  const from = dayShift(today, -(span - 1));
  const byDay = new Map<string, DayTotal>();
  for (const row of rows) {
    const day = String(row.day ?? "");
    if (!isDay(day) || day < from || day > today) continue;
    const device = String(row.device ?? "");
    const seconds = count(row.seconds);
    const pages = count(row.pages, Infinity);
    const held = byDay.get(day) ?? { day, seconds: 0, pages: 0, devices: [] };
    held.seconds += seconds;
    held.pages += pages;
    const mine = held.devices.find((d) => d.device === device);
    if (mine) {
      mine.seconds += seconds;
      mine.pages += pages;
    } else held.devices.push({ device, seconds, pages });
    byDay.set(day, held);
  }
  const out: DayTotal[] = [];
  for (let i = 0; i < span; i++) {
    const day = dayShift(from, i);
    out.push(byDay.get(day) ?? { day, seconds: 0, pages: 0, devices: [] });
  }
  return out;
}

/** The strip on the shelf: today, the last seven days and the streak, over a window of days. */
export function activitySummary(rows: DayRow[], today: string, days = 30): Summary {
  const list = dayTotals(rows, today, days);
  const weekFrom = dayShift(today, -6);
  const total = list.find((d) => d.day === today);
  // The streak reads every row, not the window, since a habit can outrun the strip that draws it.
  const read = new Set(rows.filter((r) => isDay(r.day) && count(r.seconds) > 0).map((r) => String(r.day)));
  return {
    today,
    todaySeconds: total?.seconds ?? 0,
    todayPages: total?.pages ?? 0,
    weekSeconds: list.reduce((sum, d) => (d.day >= weekFrom && d.day <= today ? sum + d.seconds : sum), 0),
    seconds: list.reduce((sum, d) => sum + d.seconds, 0),
    streak: streakCount(read, today),
    days: list,
  };
}

const FIELDS = "_docID device day seconds pages books updatedAt";

/** A device adds to its own row for the day; a row it does not have yet is created. */
export async function recordActivity(url: string, session: Session): Promise<DayWrite & { _docID?: string; created: boolean }> {
  const found = await gqlData(
    url,
    `query ($device: String, $day: String) { ReadingDay(filter: {device: {_eq: $device}, day: {_eq: $day}}, limit: 1) { ${FIELDS} } }`,
    { device: session.device, day: session.day },
  );
  const held: DayRow | undefined = found.ReadingDay?.[0];
  const wrote = addSession(held, session);
  const vars = { seconds: wrote.seconds, pages: wrote.pages, books: wrote.books, at: wrote.updatedAt };
  if (held?._docID) {
    await gqlData(
      url,
      `mutation ($docID: [ID!], $seconds: Int, $pages: Int, $books: String, $at: DateTime) {
  update_ReadingDay(docID: $docID, input: {seconds: $seconds, pages: $pages, books: $books, updatedAt: $at}) { _docID }
}`,
      { docID: [held._docID], ...vars },
    );
    return { ...wrote, _docID: held._docID, created: false };
  }
  const added = await gqlData(
    url,
    `mutation ($device: String, $day: String, $seconds: Int, $pages: Int, $books: String, $at: DateTime) {
  add_ReadingDay(input: {device: $device, day: $day, seconds: $seconds, pages: $pages, books: $books, updatedAt: $at}) { _docID }
}`,
    { device: wrote.device, day: wrote.day, ...vars },
  );
  return { ...wrote, _docID: added.add_ReadingDay?.[0]?._docID, created: true };
}

/** Every day row this node holds, which is every device's, so the strip counts claims made anywhere. */
export async function activityRows(url: string): Promise<DayRow[]> {
  const d = await gqlData(url, `query { ReadingDay { ${FIELDS} } }`);
  return d.ReadingDay ?? [];
}

export async function activitySummaryOf(url: string, today: string, days = 30): Promise<Summary> {
  return activitySummary(await activityRows(url), today, days);
}

/** One device's reading today, which is what its card says. */
export async function readToday(url: string, device: string, today: string): Promise<number> {
  const d = await gqlData(url, `query ($device: String, $today: String) { ReadingDay(filter: {device: {_eq: $device}, day: {_eq: $today}}) { ${FIELDS} } }`, { device, today });
  return (d.ReadingDay ?? []).reduce((sum: number, row: DayRow) => sum + count(row.seconds), 0);
}
