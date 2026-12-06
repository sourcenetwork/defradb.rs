import { test } from "node:test";
import assert from "node:assert/strict";
import { cacheForget, cacheGet, cacheSet, locate, paginate, PAGE_SIZES, pageLimit, pageSize, type Page } from "../lib/pages.ts";

const paragraph = (seed: string, words: number) =>
  Array.from({ length: words }, (_, i) => `${seed}${i}`).join(" ") + ".";

/** Every paragraph of a page is a true slice of the body, headings included. */
function assertSlices(body: string, pages: Page[]) {
  for (const page of pages) {
    assert.equal(page.paragraphs.length, page.offsets.length);
    page.paragraphs.forEach((text, i) => {
      assert.equal(body.slice(page.offsets[i], page.offsets[i] + text.length), text);
      assert.ok(page.offsets[i] >= page.start && page.offsets[i] + text.length <= page.end);
    });
  }
}

/** No paragraph is lost or served twice, and the pages never step backwards. */
function assertCoverage(body: string, pages: Page[]) {
  const seen = pages.flatMap((p) => p.paragraphs).join(" ").replace(/\s+/g, " ").trim();
  const whole = body.replace(/^# /gm, "").replace(/\s+/g, " ").trim();
  assert.equal(seen, whole);
  for (let i = 1; i < pages.length; i++) assert.ok(pages[i].start > pages[i - 1].start);
  for (let i = 1; i < pages.length; i++) assert.ok(pages[i].start >= pages[i - 1].end);
}

const BOOK = [
  "# Opening",
  paragraph("intro", 150),
  paragraph("rain", 200),
  "# Chapter 1",
  paragraph("thread", 250),
  paragraph("spring", 230),
  paragraph("channel", 210),
  "# Chapter 2",
  paragraph("sea", 260),
  paragraph("sand", 220),
  "# Chapter 3",
  paragraph("delta", 180),
].join("\n\n");

test("every paragraph is a true slice of the body, at every page size", () => {
  for (const size of ["s", "m", "l"] as const) {
    const { pages } = paginate(BOOK, size);
    assert.ok(pages.length > 1);
    assertSlices(BOOK, pages);
    assertCoverage(BOOK, pages);
  }
});

test("pages cover the body in order, each one within its size but a single long paragraph", () => {
  const { pages } = paginate(BOOK, "s");
  for (const page of pages) {
    const longest = Math.max(...page.paragraphs.map((p) => p.length));
    const span = page.end - page.start;
    assert.ok(span <= PAGE_SIZES.s || page.paragraphs.length === 1, `page ${page.index} spans ${span}`);
    assert.ok(longest <= PAGE_SIZES.s || page.paragraphs.length === 1);
  }
  const covered = pages.map((p) => [p.start, p.end]);
  for (let i = 1; i < covered.length; i++) assert.ok(covered[i][0] >= covered[i - 1][1]);
});

test("a long paragraph splits at a sentence end", () => {
  const sentences = Array.from({ length: 24 }, (_, i) => paragraph(`part${i}`, 28));
  const body = ["# One", sentences.join(" ")].join("\n\n");
  assert.ok(sentences.join(" ").length > PAGE_SIZES.s * 3);
  const { pages } = paginate(body, "s");
  assert.ok(pages.length >= 3);
  assertSlices(body, pages);
  for (const page of pages.slice(0, -1)) {
    const last = page.paragraphs[page.paragraphs.length - 1];
    assert.match(last, /[.!?]$/, `page ${page.index} ends mid-sentence: ${last.slice(-24)}`);
  }
  assert.equal(pages.flatMap((p) => p.paragraphs).join(" "), [`One`, sentences.join(" ")].join(" "));
});

test("a page with a quarter or more of room left splits the next paragraph instead of moving it whole", () => {
  const first = "The spring feeds the channel. ".repeat(15);
  const sentences = Array.from({ length: 8 }, (_, i) => paragraph(`sand${i}`, 28));
  const body = ["# One", first, sentences.join(" ")].join("\n\n");
  const room = PAGE_SIZES.s - (2 + "One".length + 2 + first.length + 2);
  assert.ok(room > PAGE_SIZES.s * 0.25, `room ${room}`);
  const { pages } = paginate(body, "s");
  assert.equal(pages[0].paragraphs.length, 3);
  assert.match(pages[0].paragraphs[2], /[.!?]$/);
  assertSlices(body, pages);
  assertCoverage(body, pages);
  // The two halves are slices of one paragraph, split at a sentence end and joined by a single space.
  const whole = sentences.join(" ");
  assert.ok(whole.startsWith(pages[0].paragraphs[2]));
  assert.equal(pages[0].paragraphs[2] + " " + pages[1].paragraphs[0], whole.slice(0, pages[0].paragraphs[2].length + 1 + pages[1].paragraphs[0].length));
});

test("a page with less than a quarter left moves the whole paragraph to the next page", () => {
  const first = "The spring feeds the channel. ".repeat(38);
  const second = Array.from({ length: 4 }, (_, i) => paragraph(`sand${i}`, 28)).join(" ");
  const body = ["# One", first, second].join("\n\n");
  const room = PAGE_SIZES.s - (2 + "One".length + 2 + first.length + 2);
  assert.ok(room < PAGE_SIZES.s * 0.25, `room ${room}`);
  const { pages } = paginate(body, "s");
  assert.equal(pages[0].paragraphs.length, 2);
  assert.equal(pages[1].paragraphs[0], second);
  assert.equal(pages[1].start, body.indexOf(second));
  assertSlices(body, pages);
  assertCoverage(body, pages);
});

test("a paragraph with no sentence end and no space is cut hard", () => {
  const body = "x".repeat(PAGE_SIZES.s * 2 + 10);
  const { pages } = paginate(body, "s");
  assert.ok(pages.length >= 3);
  assertSlices(body, pages);
  assert.equal(pages.map((p) => p.paragraphs.join("")).join(""), body);
});

test("chapters list the pages their heading starts", () => {
  const { pages, chapters } = paginate(BOOK, "s");
  assert.deepEqual(chapters.map((c) => c.title), ["Opening", "Chapter 1", "Chapter 2", "Chapter 3"]);
  for (const chapter of chapters) {
    assert.ok(BOOK.includes(chapter.title));
    const page = pages[chapter.page];
    assert.ok(page.start <= chapter.offset && chapter.offset <= page.end);
    const at = page.offsets.indexOf(chapter.offset);
    assert.ok(at >= 0);
    assert.deepEqual(page.headings, [...page.headings].sort((a, b) => a - b));
    assert.ok(page.headings.includes(at));
  }
  const chapterOf = chapters.map((c) => c.title);
  for (const page of pages) assert.ok(chapterOf.includes(page.chapter));
  assert.equal(pages[0].chapter, "Opening");
});

test("a page's chapter is the last heading at or before its start", () => {
  const body = ["# A", paragraph("a", 200), "# B", paragraph("b", 200)].join("\n\n");
  const { pages } = paginate(body, "s");
  const seen = [...new Set(pages.map((p) => p.chapter))];
  assert.deepEqual(seen, ["A", "B"]);
  for (const page of pages) {
    const headingAt = body.lastIndexOf("# ", page.start);
    const title = headingAt < 0 ? "Opening" : body.slice(headingAt + 2).split("\n")[0];
    // A heading is stored without its `# `, so the page must name it in full.
    assert.ok(page.chapter === title || page.chapter === "Opening", `${page.index}: ${page.chapter} vs ${title}`);
  }
});

test("locate finds the page of the first, a middle and the last offset", () => {
  const body = paragraph("x", 2400);
  const { pages } = paginate(body, "s");
  assert.ok(pages.length >= 4);
  for (const offset of [0, Math.floor(body.length / 2), body.length - 1]) {
    const index = locate(pages, offset);
    assert.ok(pages[index].start <= offset);
    if (index + 1 < pages.length) assert.ok(offset < pages[index + 1].start);
  }
  assert.equal(locate(pages, 0), 0);
  assert.equal(locate(pages, body.length - 1), pages.length - 1);
  assert.equal(locate([], 5), 0);
});

test("page sizes are 1400, 2200 and 3200, and an unknown size reads as m", () => {
  assert.deepEqual(PAGE_SIZES, { s: 1400, m: 2200, l: 3200 });
  assert.equal(pageSize("s"), "s");
  assert.equal(pageSize("l"), "l");
  assert.equal(pageSize("m"), "m");
  assert.equal(pageSize("huge"), "m");
  assert.equal(pageSize(null), "m");
});

test("a size may be a character count, clamped to 400..8000", () => {
  assert.equal(pageSize("1234"), 1234);
  assert.equal(pageSize("400"), 400);
  assert.equal(pageSize("8000"), 8000);
  assert.equal(pageSize("399"), 400);
  assert.equal(pageSize("12"), 400);
  assert.equal(pageSize("9000"), 8000);
  assert.equal(pageSize(" 1234 "), 1234);
  assert.equal(pageSize("12.5"), "m");
  assert.equal(pageSize("-7"), "m");
  assert.equal(pageSize(""), "m");
  assert.equal(pageLimit(1234), 1234);
  assert.equal(pageLimit("l"), PAGE_SIZES.l);
});

test("a character count pages the body at that many characters", () => {
  const body = ["# A", paragraph("a", 200), paragraph("b", 200)].join("\n\n");
  assert.ok(body.length > 1200);
  const { pages } = paginate(body, pageSize("600"));
  assert.ok(pages.length >= 2);
  assertSlices(body, pages);
  assertCoverage(body, pages);
  for (const page of pages) assert.ok(page.end - page.start <= 600 || page.paragraphs.length === 1);
});

test("the cache key is the character count, so two spellings of one size share an entry", () => {
  const body = "# A\n\nfirst.\n\nsecond.";
  const { pages } = paginate(body, 1234);
  cacheSet("/node", "bae-num", 1234, body, { pages, chapters: [] });
  assert.equal(cacheGet("/node", "bae-num", 1234)?.body, body);
  // A size above the cap is stored under the cap it was cut to.
  cacheSet("/node", "bae-big", 9000, body, { pages, chapters: [] });
  assert.equal(cacheGet("/node", "bae-big", 8000)?.body, body);
  assert.equal(cacheGet("/node", "bae-big", "l"), null);
  cacheForget("/node", "bae-num");
  cacheForget("/node", "bae-big");
  assert.equal(cacheGet("/node", "bae-num", 1234), null);
});

test("a contents list of chapter rows is no chapter, so only the real headings are listed", () => {
  const body = [
    "CHAPTER I. The Spring",
    "CHAPTER II. The Delta",
    "# CHAPTER I. The Spring",
    paragraph("spring", 120),
    "# CHAPTER II. The Delta",
    paragraph("delta", 120),
  ].join("\n\n");
  const { chapters } = paginate(body, "s");
  assert.deepEqual(chapters.map((c) => c.title), ["CHAPTER I. The Spring", "CHAPTER II. The Delta"]);
  for (const c of chapters) assert.ok(body.startsWith("# ", c.offset - 2), `${c.title} is a real heading`);
});

test("an empty body has no pages and no chapters", () => {
  const { pages, chapters } = paginate("", "m");
  assert.deepEqual(pages, []);
  assert.deepEqual(chapters, []);
});

test("the cache serves a body back and an edit forgets it", () => {
  const body = "# A\n\nfirst.\n\nsecond.";
  const { pages } = paginate(body, "s");
  cacheSet("/node", "bae-1", "s", body, { pages, chapters: [] });
  assert.equal(cacheGet("/node", "bae-1", "s")?.body, body);
  assert.equal(cacheGet("/node", "bae-1", "m"), null);
  cacheForget("/node", "bae-1");
  assert.equal(cacheGet("/node", "bae-1", "s"), null);
});

test("the cache keeps at most sixteen entries", () => {
  for (let i = 0; i < 20; i++) cacheSet("/node", `bae-${i}`, "m", "x", { pages: [], chapters: [] });
  assert.equal(cacheGet("/node", "bae-0", "m"), null);
  assert.ok(cacheGet("/node", "bae-19", "m"));
  cacheForget("/node", "bae-19");
});
