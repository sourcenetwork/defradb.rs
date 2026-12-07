import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { TextSource, splitWords } from "../ui/app/layout.js";

const SIZE = 8000; // the page size the module asks the app server for
const PHONE = 390; // a narrow phone, the width the tap targets have to hold at
const CSS = readFileSync(new URL("../ui/app.css", import.meta.url), "utf8");

interface Page {
  index: number;
  start: number;
  end: number;
  paragraphs: string[];
  offsets: number[];
  headings: number[];
}

/** Paragraph pieces of a body, headings unwrapped, with the true offsets their text starts at. */
function pieces(body: string) {
  const out: { text: string; offset: number; heading: boolean }[] = [];
  const take = (from: number, to: number) => {
    const raw = body.slice(from, to);
    const text = raw.trim();
    if (!text) return;
    const at = from + (raw.length - raw.trimStart().length);
    if (!text.startsWith("# ")) {
      out.push({ text, offset: at, heading: false });
      return;
    }
    const after = text.slice(2);
    out.push({ text: after.trim(), offset: at + 2 + (after.length - after.trimStart().length), heading: true });
  };
  let from = 0;
  for (const m of body.matchAll(/\n[ \t]*\n/g)) {
    take(from, m.index);
    from = m.index + m[0].length;
  }
  take(from, body.length);
  return out;
}

/**
 * Cuts pages on the contract: a paragraph too long for one page keeps its opening here and its rest on
 * the next, at the offset the opening ends. `dropSpace` cuts the space off instead, as the app's own
 * paginator does, leaving a one-character gap before the rest.
 */
function extract(body: string, dropSpace = false): Page[] {
  const pages: Page[] = [];
  const queue = pieces(body);
  let open: Page | null = null;
  const close = () => {
    if (open) pages.push(open);
    open = null;
  };
  const put = (page: Page, text: string, offset: number, heading: boolean) => {
    if (heading) page.headings.push(page.paragraphs.length);
    page.paragraphs.push(text);
    page.offsets.push(offset);
    page.end = offset + text.length;
  };
  for (let i = 0; i < queue.length; i++) {
    const piece = queue[i];
    if (!open) open = { index: pages.length, start: piece.offset, end: piece.offset, paragraphs: [], offsets: [], headings: [] };
    if (piece.offset + piece.text.length <= open.start + SIZE || !open.paragraphs.length) {
      put(open, piece.text, piece.offset, piece.heading);
      continue;
    }
    // A heading belongs at the top of a page, so one that does not fit opens the next page instead.
    if (piece.heading) {
      close();
      i--;
      continue;
    }
    const room = open.start + SIZE - piece.offset;
    const space = piece.text.slice(0, Math.max(1, room)).lastIndexOf(" ");
    const cut = space > 0 ? space + 1 : Math.max(1, room);
    const kept = dropSpace && space > 0 ? cut - 1 : cut;
    put(open, piece.text.slice(0, kept), piece.offset, piece.heading);
    const rest = piece.text.slice(cut);
    close();
    if (rest) queue.splice(i + 1, 0, { text: rest, offset: piece.offset + cut, heading: false });
  }
  close();
  return pages;
}

const para = (seed: string, words: number) => Array.from({ length: words }, (_, i) => `${seed}${i}`).join(" ");

/** A fake book of whole pages: a heading, one paragraph long enough to cross the first page break, then filler. */
function makeBook(pageCount = 3) {
  const parts = ["# Opening", para("long", 1500), "# Chapter"];
  let chars = parts.join("\n\n").length;
  for (let n = 0; chars < pageCount * SIZE - 1000; n++) {
    const text = para(`w${n}`, 70);
    parts.push(text);
    chars += text.length + 2;
  }
  const body = parts.join("\n\n");
  return { body, pages: extract(body) };
}

/** A `fetchJson` over a fake book that remembers what it was asked for. */
function fake(book: { body: string; pages: Page[] }) {
  const asked: string[] = [];
  const fetchJson = async (path: string) => {
    asked.push(path);
    const url = new URL(path, "http://fake");
    if (url.pathname.endsWith("/locate")) {
      const offset = Number(url.searchParams.get("offset") ?? 0);
      let page = 0;
      for (const p of book.pages) if (p.start <= offset) page = p.index;
      return { page };
    }
    const from = Number(url.searchParams.get("from") ?? 0);
    const count = Number(url.searchParams.get("count") ?? 1);
    return { total: book.pages.length, length: book.body.length, pages: book.pages.slice(from, from + count) };
  };
  return { fetchJson, asked };
}

const queries = (asked: string[]) =>
  asked.map((p) => {
    const url = new URL(p, "http://fake");
    return `${url.pathname}${url.search}`;
  });

/** Loads a whole book, page by page. */
async function whole(book: { body: string; pages: Page[] }) {
  const source = new TextSource(fake(book).fetchJson, "/books/b1");
  for (const page of book.pages) await source.ensure(page.start);
  return source;
}

test("splitWords cuts after each word and the spaces that follow it", () => {
  assert.deepEqual(splitWords("one two three"), [4, 8, 13]);
  assert.deepEqual(splitWords("One, two."), [5, 9]);
});

test("splitWords steps over several spaces, tabs and a lone word", () => {
  assert.deepEqual(splitWords("one  two\tthree "), [5, 9, 15]);
  assert.deepEqual(splitWords("Hello"), [5]);
  assert.deepEqual(splitWords("   lead"), [7]);
  assert.deepEqual(splitWords(""), []);
});

const book = makeBook();

test("the fake book has three pages, and one paragraph crosses the first page break", () => {
  assert.equal(book.pages.length, 3);
  const [first, second] = book.pages;
  assert.equal(second.offsets[0], first.end); // the contract the join relies on
  assert.ok(first.paragraphs.length > 1);
  assert.equal(book.body.slice(second.offsets[0], second.offsets[0] + second.paragraphs[0].length), second.paragraphs[0]);
});

test("ensure finds the page, then loads it with the neighbours it lacks", async () => {
  const { fetchJson, asked } = fake(book);
  const source = new TextSource(fetchJson, "/books/b1");
  await source.ensure(0);
  assert.equal(source.length, book.body.length);
  // From page 0 there is no previous page, so pages 0 and 1 arrive together.
  assert.deepEqual(queries(asked), ["/books/b1/locate?offset=0&size=8000", "/books/b1/pages?from=0&count=2&size=8000"]);
  await source.ensure(book.pages[2].start);
  // Both neighbours of page 1 are held, so only page 2 is fetched.
  assert.deepEqual(queries(asked).slice(2), ["/books/b1/pages?from=2&count=1&size=8000"]);
  assert.equal(source.loaded, 3);
});

test("ensure does not fetch a page it already holds", async () => {
  const { fetchJson, asked } = fake(book);
  const source = new TextSource(fetchJson, "/books/b1");
  await source.ensure(book.pages[0].start + 100);
  const n = asked.length;
  await source.ensure(book.pages[0].start + 200);
  assert.equal(asked.length, n);
});

test("blocksFrom starts at a page start, with headings marked", async () => {
  const source = await whole(book);
  const first = book.pages[0];
  const { blocks, more } = source.blocksFrom(0, Infinity);
  // One paragraph is lost per page break whose pieces are joined back together.
  const entries = book.pages.reduce((n, p) => n + p.paragraphs.length, 0);
  const joins = book.pages.slice(1).filter((p, i) => p.offsets[0] - book.pages[i].end <= 1).length;
  assert.ok(joins > 0, "the book has a split paragraph");
  assert.equal(blocks.length, entries - joins);
  assert.equal(blocks[0].start, first.offsets[0]);
  assert.equal(blocks[0].text, "Opening");
  assert.equal(blocks[0].heading, true);
  assert.equal(blocks[1].heading, false);
  assert.equal(more, false);
  // A heading the paginator moved off a full page still gets its own block.
  assert.deepEqual(
    blocks.filter((b) => b.heading).map((b) => b.text),
    ["Opening", "Chapter"],
  );
  for (const block of blocks) assert.equal(book.body.slice(block.start, block.start + block.text.length), block.text);
});

test("blocksFrom cuts the first block to begin exactly at the offset", async () => {
  const source = await whole(book);
  const offset = book.pages[0].offsets[1] + 5;
  const { blocks } = source.blocksFrom(offset, 200);
  assert.ok(blocks.length >= 1);
  assert.equal(blocks[0].start, offset);
  assert.equal(blocks[0].text, book.body.slice(offset, offset + blocks[0].text.length));
  assert.ok(blocks.reduce((n, b) => n + b.text.length, 0) <= 200);
});

test("blocksFrom joins the paragraph the server split, at true offsets", async () => {
  const source = await whole(book);
  const [first, second] = book.pages;
  const seam = second.offsets[0];
  const { blocks } = source.blocksFrom(first.start, Infinity);
  const block = blocks.find((b) => b.start <= seam && seam < b.start + b.text.length);
  assert.ok(block, "one block spans the page break");
  assert.equal(block.start, first.offsets[1]);
  assert.equal(block.text, book.body.slice(block.start, block.start + block.text.length));
  const tail = first.paragraphs[first.paragraphs.length - 1];
  const rest = second.paragraphs[0];
  assert.ok(block.text.startsWith(tail), "the opening is kept whole");
  assert.ok(block.text.endsWith(rest), "the rest follows it");
  assert.equal(source.paragraphStartBefore(seam), block.start);
});

test("blocksFrom puts back the space the app's own paginator drops at a break", async () => {
  const cut = { body: book.body, pages: extract(book.body, true) };
  assert.equal(cut.pages[1].offsets[0], cut.pages[0].end + 1); // the gap the split leaves
  const source = await whole(cut);
  const seam = cut.pages[1].offsets[0];
  const { blocks } = source.blocksFrom(cut.pages[0].start, Infinity);
  const block = blocks.find((b) => b.start <= seam && seam < b.start + b.text.length);
  assert.ok(block, "the two pieces are still one block");
  const tail = cut.pages[0].paragraphs[cut.pages[0].paragraphs.length - 1];
  assert.ok(block.text.startsWith(`${tail} `), "the dropped space is back");
});

test("blocksFrom reads on from an offset inside the split paragraph", async () => {
  const source = await whole(book);
  const [first, second] = book.pages;
  const offset = second.offsets[0] + 4;
  const { blocks } = source.blocksFrom(offset, Infinity);
  assert.equal(blocks[0].start, offset);
  assert.equal(blocks[0].text, book.body.slice(offset, offset + blocks[0].text.length));
  // The block is the rest of the paragraph, cut to begin at the offset.
  assert.equal(blocks[0].text, second.paragraphs[0].slice(4));
  assert.equal(source.paragraphStartBefore(offset), first.offsets[1]);
});

test("blocksFrom stops at maxChars and says more, and says no more at the end", async () => {
  const source = await whole(book);
  const short = source.blocksFrom(0, 100);
  assert.ok(short.blocks.reduce((n, b) => n + b.text.length, 0) <= 100);
  assert.equal(short.more, true);
  assert.equal(source.blocksFrom(0, Infinity).more, false);
  const last = source.blocksFrom(source.length - 10, Infinity);
  assert.equal(last.blocks.length, 1);
  assert.equal(last.more, false);
  assert.equal(last.blocks[0].start + last.blocks[0].text.length, source.length);
});

test("blocksFrom cuts at a word when maxChars falls inside a paragraph", async () => {
  const source = await whole(book);
  const { blocks } = source.blocksFrom(0, 300);
  assert.ok(blocks.reduce((n, b) => n + b.text.length, 0) <= 300);
  const cut = blocks[blocks.length - 1];
  const end = cut.start + cut.text.length;
  assert.equal(book.body.slice(cut.start, end), cut.text);
  assert.ok(/\s/.test(book.body[end - 1]), "the cut falls after a word, past its spaces");
  assert.equal(blocks.length, 2);
  assert.equal(blocks[1].start + blocks[1].text.length, end);
  assert.ok(end < book.pages[0].end, "the cut block is shorter than the page it came from");
});

test("blocksFrom tells `more` while the book goes on unloaded", async () => {
  const source = new TextSource(fake(book).fetchJson, "/books/b1");
  await source.ensure(0); // pages 0 and 1 only
  assert.equal(source.blocksFrom(0, Infinity).more, true);
});

test("paragraphStartBefore gives the paragraph start, and the one before at a start", async () => {
  const source = await whole(book);
  const page = book.pages[1];
  // Page 1 opens with the rest of the split paragraph, then the chapter heading, then its text.
  assert.equal(book.body.slice(page.offsets[1], page.offsets[1] + page.paragraphs[1].length), page.paragraphs[1]);
  assert.equal(page.paragraphs[1], "Chapter");
  assert.equal(source.paragraphStartBefore(page.offsets[2] + 3), page.offsets[2]);
  assert.equal(source.paragraphStartBefore(page.offsets[2]), page.offsets[1]); // the heading before it
  assert.equal(source.paragraphStartBefore(page.offsets[1]), book.pages[0].offsets[1]); // the split paragraph
  assert.equal(source.paragraphStartBefore(page.offsets[0] + 1), book.pages[0].offsets[1]); // inside that paragraph
  assert.equal(source.paragraphStartBefore(0), book.pages[0].offsets[0]); // nothing precedes the opening heading
});

test("ensure keeps at most twelve server pages, dropping the farthest", async () => {
  const big = makeBook(20);
  assert.equal(big.pages.length, 20);
  const { fetchJson, asked } = fake(big);
  const source = new TextSource(fetchJson, "/books/b2");
  for (const page of big.pages) {
    await source.ensure(page.start);
    assert.ok(source.loaded <= 12, `held ${source.loaded} pages at ${page.start}`);
    // The page just read is still held, and its text is a true slice of the book.
    const { blocks } = source.blocksFrom(page.start, 60);
    assert.equal(blocks[0].start, page.start);
    assert.equal(big.body.slice(blocks[0].start, blocks[0].start + blocks[0].text.length), blocks[0].text);
  }
  // No page was fetched twice going forward, so eviction never dropped one just read.
  const fetched = queries(asked).filter((q) => q.includes("/pages?"));
  const froms = new Set(fetched.map((q) => new URL(q, "http://fake").searchParams.get("from")));
  assert.ok(froms.size >= 18, `fetched ${froms.size} distinct starts`);
  // Reading back to the front holds the front pages, not the ones just left.
  await source.ensure(0);
  assert.ok(source.loaded <= 12);
  const front = source.blocksFrom(0, 60);
  assert.equal(front.blocks[0].start, big.pages[0].offsets[0]);
  assert.equal(big.body.slice(front.blocks[0].start, front.blocks[0].start + front.blocks[0].text.length), front.blocks[0].text);
});

/* ---------- a phone's tap targets ---------- */

/** True when a media prelude still holds at `width`; every other at-rule is taken to apply. */
function holds(prelude: string, width: number) {
  const max = prelude.match(/max-width:\s*(\d+)px/);
  const min = prelude.match(/min-width:\s*(\d+)px/);
  if (max && width > Number(max[1])) return false;
  if (min && width < Number(min[1])) return false;
  return true;
}

/** The style rules that still apply at `width`, in source order, so the last one to set a property wins. */
function rulesAt(width: number) {
  const css = CSS.replace(/\/\*[\s\S]*?\*\//g, "");
  const rules: { selectors: string[]; decls: Map<string, string> }[] = [];
  const open: boolean[] = [true];
  let from = 0;
  for (let i = 0; i < css.length; i++) {
    if (css[i] === "}") {
      open.pop();
      from = i + 1;
      continue;
    }
    if (css[i] !== "{") continue;
    const prelude = css.slice(from, i).trim();
    from = i + 1;
    const here = open[open.length - 1];
    if (prelude.startsWith("@")) {
      open.push(here && holds(prelude, width));
      continue;
    }
    const end = css.indexOf("}", i);
    if (here) {
      const decls = new Map<string, string>();
      for (const part of css.slice(i + 1, end).split(";")) {
        const at = part.indexOf(":");
        if (at > 0) decls.set(part.slice(0, at).trim(), part.slice(at + 1).trim());
      }
      rules.push({ selectors: prelude.split(",").map((s) => s.trim().replace(/\s+/g, " ")), decls });
    }
    i = end;
    from = end + 1;
  }
  return rules;
}

/** What a selector's property settles to at `width`, as the cascade would leave it. */
function styleAt(selector: string, property: string, width = PHONE) {
  let value = "";
  for (const rule of rulesAt(width)) {
    if (!rule.selectors.includes(selector)) continue;
    const said = rule.decls.get(property);
    if (said !== undefined) value = said;
  }
  return value;
}

test("a 390 px phone still has the CSS the tap targets are read from", () => {
  assert.equal(styleAt(".rd-tools button", "padding"), "6px 8px");
});

test("a reader's toolbar buttons hold 44 by 44 on a phone, and wrap rather than shrink", () => {
  assert.equal(styleAt(".rd-tools button", "min-width"), "44px");
  assert.equal(styleAt(".rd-tools button", "min-height"), "44px");
  assert.equal(styleAt(".rd-tools", "flex-wrap"), "wrap");
});

test("the two toolbar buttons whose base rule names a width keep the 44 px minimum", () => {
  assert.equal(styleAt(".rd-tools #btn-say", "min-width"), "44px");
  assert.equal(styleAt(".rd-tools #say-rate-btn", "min-width"), "44px");
});

test("the Ask checkbox control is 44 px tall, and the box inside it stays a box", () => {
  assert.equal(styleAt(".ask-counts label", "min-height"), "44px");
  assert.equal(styleAt(".ask-counts input[type=checkbox]", "min-height"), "0");
  assert.equal(styleAt(".ask-counts input[type=checkbox]", "height"), "18px");
});

test("the other-books switch is a thumb-sized target too", () => {
  assert.equal(styleAt(".sim-other", "min-height"), "44px");
  assert.equal(styleAt(".sim-other input[type=checkbox]", "height"), "18px");
});
