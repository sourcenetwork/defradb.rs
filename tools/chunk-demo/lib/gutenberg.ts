import { mkdir, readFile, writeFile } from "node:fs/promises";
import { existsSync } from "node:fs";
import { join } from "node:path";

export interface CatalogBook {
  id: number;
  title: string;
  author: string;
  size: string;
}

export const CATALOG: CatalogBook[] = [
  { id: 1952, title: "The Yellow Wallpaper", author: "Charlotte Perkins Gilman", size: "50 KB" },
  { id: 5200, title: "Metamorphosis", author: "Franz Kafka", size: "140 KB" },
  { id: 11, title: "Alice's Adventures in Wonderland", author: "Lewis Carroll", size: "170 KB" },
  { id: 46, title: "A Christmas Carol", author: "Charles Dickens", size: "180 KB" },
  { id: 84, title: "Frankenstein", author: "Mary Shelley", size: "440 KB" },
  { id: 1661, title: "The Adventures of Sherlock Holmes", author: "Arthur Conan Doyle", size: "600 KB" },
  { id: 1342, title: "Pride and Prejudice", author: "Jane Austen", size: "750 KB" },
  { id: 2701, title: "Moby-Dick", author: "Herman Melville", size: "1.2 MB" },
  { id: 2600, title: "War and Peace", author: "Leo Tolstoy", size: "3.2 MB" },
];

export interface CleanBook {
  title: string;
  author: string;
  body: string;
}

const CACHE = join(import.meta.dirname, "..", ".cache", "gutenberg");

export async function fetchGutenberg(id: number): Promise<CleanBook> {
  if (!Number.isInteger(id) || id <= 0) throw new Error(`bad Gutenberg id ${id}`);
  const file = join(CACHE, `pg${id}.txt`);
  let raw: string;
  if (existsSync(file)) {
    raw = await readFile(file, "utf8");
  } else {
    raw = await download(id);
    await mkdir(CACHE, { recursive: true });
    await writeFile(file, raw);
  }
  const known = CATALOG.find((b) => b.id === id);
  return cleanGutenberg(raw, known);
}

/** The mirrors' path: every digit but the last as a folder, then the id. */
function mirrorPath(id: number): string {
  const d = String(id);
  const dirs = d.length === 1 ? ["0"] : d.slice(0, -1).split("");
  return `${dirs.join("/")}/${d}`;
}

/** The main site first, then mirrors, since the main site goes down for maintenance. */
function candidates(id: number): string[] {
  const path = mirrorPath(id);
  const mirrors = ["https://mirrors.xmission.com/gutenberg", "https://mirror.csclub.uwaterloo.ca/gutenberg", "https://mirrors.ocf.berkeley.edu/gutenberg"];
  return [
    `https://www.gutenberg.org/cache/epub/${id}/pg${id}.txt`,
    ...mirrors.flatMap((m) => [`${m}/${path}/${id}-0.txt`, `${m}/${path}/${id}.txt`]),
  ];
}

/** A file counts only with its end marker, so a cut-off download is never cached. */
async function download(id: number): Promise<string> {
  const errors: string[] = [];
  for (const url of candidates(id)) {
    try {
      const res = await fetch(url, { headers: { "user-agent": "chunk-demo" }, signal: AbortSignal.timeout(30000) });
      const text = await res.text();
      if (res.ok && /\*\*\* ?END OF (THE|THIS) PROJECT GUTENBERG/i.test(text)) return text;
      errors.push(`${url}: ${res.ok ? "incomplete file" : res.status}`);
    } catch (e) {
      errors.push(`${url}: ${(e as Error).message}`);
    }
  }
  throw new Error(`could not download book ${id}: ${errors.join("; ")}`);
}

export function cleanGutenberg(raw: string, known?: CatalogBook): CleanBook {
  const text = raw.replace(/\r\n?/g, "\n").replace(/^\uFEFF/, "");
  const core = gutenbergCore(text);
  const page = titlePage(core);
  const title = known?.title ?? text.match(/^Title:\s*(.+)$/m)?.[1]?.trim() ?? page?.title ?? "Untitled";
  const author = known?.author ?? text.match(/^Author:\s*(.+)$/m)?.[1]?.trim() ?? page?.author ?? "Unknown";
  return { title, author, body: toMarkdownish(core) };
}

/** The text between the START and END markers, with the marker lines gone. */
export function gutenbergCore(text: string): string {
  const start = text.search(/^\*\*\* ?START OF (THE|THIS) PROJECT GUTENBERG.*$/im);
  const end = text.search(/^\*\*\* ?END OF (THE|THIS) PROJECT GUTENBERG.*$/im);
  return text.slice(start >= 0 ? text.indexOf("\n", start) + 1 : 0, end >= 0 ? end : text.length);
}

const PARTICLES = new Set(["van", "von", "de", "da", "del", "der", "la", "le", "di", "du", "and"]);

/** A person's name: a few capitalised words, unlike the sentence that follows a `by` in prose. */
function isPerson(words: string): boolean {
  const parts = words.split(/\s+/);
  const named = (w: string) => /^\p{Lu}[\p{L}'’.-]*$/u.test(w) || PARTICLES.has(w.toLowerCase());
  return parts.length >= 2 && parts.length <= 5 && parts.every(named);
}

/** The title page's lines, blanks kept and `[Illustration: ...]` blocks dropped, since a plate carries no name. */
function titleLines(core: string): string[] {
  const out: string[] = [];
  let plain = 0;
  let plate = false;
  for (const raw of core.split("\n")) {
    const line = raw.replace(/\s+/g, " ").trim();
    if (plate) {
      if (line.includes("]")) plate = false;
      continue;
    }
    if (/^\[illustration/i.test(line)) {
      plate = !line.includes("]");
      continue;
    }
    out.push(line);
    if (line && ++plain >= 40) break;
  }
  return out;
}

/** A title line printed in capitals is title-cased, so `PRIDE.` reads as `Pride`; a lone letter may be a numeral. */
const titleCase = (line: string) =>
  /[A-Z]/.test(line) && !/[a-z]/.test(line)
    ? line.replace(/\p{L}[\p{L}'’]*/gu, (w) => (w.length > 1 ? w[0].toUpperCase() + w.slice(1).toLowerCase() : w))
    : line;

/** A file with no `Title:`/`Author:` header names itself on its title page: a title, then `by` over the author. */
export function titlePage(core: string): { title: string; author: string } | null {
  const lines = titleLines(core);
  for (let i = 1; i < lines.length; i++) {
    const by = lines[i].match(/^by\b\.?\s*(.*)$/i);
    if (!by) continue;
    // The name sits on the `by` line or on the one below it, with a comma the page adds.
    const author = (by[1] || lines.slice(i + 1).find((line) => line) || "").replace(/[.,;:]+$/, "").trim();
    if (!isPerson(author)) continue;
    // A title wraps over a few short lines, so it is the last blank-free run of lines above the `by`.
    const run: string[] = [];
    let j = i - 1;
    while (j >= 0 && !lines[j]) j--;
    for (; j >= 0 && lines[j]; j--) run.unshift(lines[j]);
    const title = run.map(titleCase).map((line) => line.replace(/[.,;:]+$/, "")).join(" ").trim();
    if (title) return { title, author };
  }
  return null;
}

const CHAPTER =
  /^(chapter|book|stave|part|letter|volume|epilogue|prologue)\b[\s.:]*([ivxlcdm]+|\d+|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|first|second|third|fourth|fifth|last|final)?\b.{0,60}$/i;
const ROMAN_ALONE = /^[IVXLC]+\.?$/;
const ROMAN_TITLE = /^[IVXLC]+\.\s+[A-Z][A-Z ,.'’-]{2,60}$/;
const CHAPTER_NUMBER =
  /^(chapter|book|stave|part|letter|volume|epilogue|prologue)\b[\s.:]*([ivxlcdm]+|\d+|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|first|second|third|fourth|fifth|last|final)?\s*[.:]?$/i;

function isChapter(line: string): boolean {
  if (line.length > 80) return false;
  return CHAPTER.test(line) || ROMAN_ALONE.test(line) || ROMAN_TITLE.test(line);
}

/** Gutenberg prints the number on one line and the title under it, which is one chapter heading. */
function isChapterTitle(lines: string[]): boolean {
  const one = lines.join(" ").replace(/\s+/g, " ");
  if (lines.length === 1) return isChapter(one);
  // Only a bare chapter number heads a chapter; a contents row carries its title, so it is no heading.
  const bare = CHAPTER_NUMBER.test(lines[0]) || ROMAN_ALONE.test(lines[0]);
  return lines.length === 2 && bare && isChapter(one);
}

/** Paragraphs on one line each, chapter lines as `# ` headings, so the splitter sees headings. */
export function toMarkdownish(core: string): string {
  const paras = core
    .split(/\n\s*\n/)
    .map((p) => p.split("\n").map((l) => l.trim()).filter(Boolean))
    .filter((lines) => lines.length > 0);
  const out: { text: string; heading: boolean }[] = paras.flatMap((lines) => {
    // A contents list is one chapter line per row, so each row stays a paragraph of its own and none is a heading.
    if (lines.length > 1 && lines.every((line) => isChapter(line))) {
      return lines.map((line) => ({ text: line.replace(/\s+/g, " "), heading: false }));
    }
    return [{ text: lines.join(" ").replace(/\s+/g, " "), heading: isChapterTitle(lines) }];
  });
  // In a run of headings only the last one starts text: the rest are a table of contents.
  for (let i = 0; i < out.length - 1; i++) {
    if (out[i].heading && out[i + 1].heading) out[i].heading = false;
  }
  return out
    .map((p) => (p.heading ? `# ${p.text}` : p.text.replace(/^#+\s*/, "")))
    .join("\n\n")
    .trim();
}
