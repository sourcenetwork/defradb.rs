import { test } from "node:test";
import assert from "node:assert/strict";
import { cacheForget, cacheGet, cacheSet, locate, paginate, PAGE_SIZES, pageSize, type Page } from "../lib/pages.ts";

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
  const sentences = Array.from({ length: 6 }, (_, i) => paragraph(`part${i}`, 60));
  const body = ["# One", sentences.join(" ")].join("\n\n");
  assert.ok(sentences.join(" ").length > PAGE_SIZES.s * 2);
  const { pages } = paginate(body, "s");
  assert.ok(pages.length >= 3);
  assertSlices(body, pages);
  for (const page of pages.slice(0, -1)) {
    const last = page.paragraphs[page.paragraphs.length - 1];
    assert.match(last, /[.!?]$/, `page ${page.index} ends mid-sentence: ${last.slice(-24)}`);
  }
  assert.equal(pages.flatMap((p) => p.paragraphs).join(" "), [`One`, sentences.join(" ")].join(" "));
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
