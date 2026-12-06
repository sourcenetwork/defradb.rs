import { extname, posix } from "node:path";
import { cleanGutenberg, gutenbergCore, titlePage } from "./gutenberg.ts";
import { unzipMap } from "./zip.ts";

export interface Upload {
  title: string;
  author: string;
  body: string;
  cover?: { mime: string; bytes: Buffer };
}

export const UNSUPPORTED = (ext: string) => `unsupported file type: ${ext} (use .txt, .md, .html or .epub)`;

export const ENTITIES: Record<string, string> = {
  amp: "&", lt: "<", gt: ">", quot: '"', apos: "'", nbsp: " ",
};

export function decodeEntities(text: string): string {
  return text.replace(/&(#x[0-9a-f]+|#\d+|[a-z]+);/gi, (whole, name: string) => {
    if (name[0] === "#") {
      const code = name[1] === "x" || name[1] === "X" ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
      return Number.isFinite(code) && code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : whole;
    }
    return ENTITIES[name.toLowerCase()] ?? whole;
  });
}

const BLOCK_BREAK = "\u0000";
const HEADING = (level: number) => `\u0001${level}\u0001`;

/** XHTML or HTML to the `# Title` and blank-line form the rest of the app reads. */
export function htmlToText(html: string): string {
  let text = html
    .replace(/<!--[\s\S]*?-->/g, "")
    // A head's `<title>` names the document; a Gutenberg footer puts the licence's own name there and it must not read as book text.
    .replace(/<head\b[\s\S]*?<\/head\s*>/gi, "")
    .replace(/<(script|style)\b[\s\S]*?<\/\1\s*>/gi, "")
    .replace(/<h([1-3])\b[^>]*>([\s\S]*?)<\/h\1\s*>/gi, (_w, lvl: string, inner: string) =>
      `${BLOCK_BREAK}${HEADING(Number(lvl))}${inner}${BLOCK_BREAK}`)
    .replace(/<\/?(p|br|div|li|tr|blockquote|section|figure|figcaption|ul|ol|table|hr|pre|h[4-6])\b[^>]*>/gi, BLOCK_BREAK)
    .replace(/<[^>]*>/g, "");
  text = decodeEntities(text);
  const blocks = text.split(BLOCK_BREAK).flatMap((block) => {
    const mark = block.match(/^\u0001([1-3])\u0001([\s\S]*)$/);
    const one = (mark ? mark[2] : block).replace(/[ \t\r\n\f\v]+/g, " ").trim();
    if (!one) return [];
    return [mark ? `# ${one}` : one];
  });
  return blocks.join("\n\n");
}

/** The first `# ` heading, or the file name, as the title of a plain text file. */
function plainTitle(text: string, name: string): string {
  const heading = text.match(/^#[ \t]+(.+)$/m);
  if (heading) return heading[1].trim();
  return name.slice(0, name.length - extname(name).length) || "Untitled";
}

/** A Gutenberg file's own markers name it best; a header first, then the title page above the text. */
function gutenberg(bytes: Buffer, name: string): Upload {
  const raw = bytes.toString("utf8").replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
  const page = titlePage(gutenbergCore(raw));
  const known = {
    id: 0,
    title: raw.match(/^Title:\s*(.+)$/m)?.[1]?.trim() || page?.title || plainTitle(raw, name),
    author: raw.match(/^Author:\s*(.+)$/m)?.[1]?.trim() || page?.author || "unknown",
    size: "",
  };
  return cleanGutenberg(raw, known);
}

function textFile(bytes: Buffer, name: string): Upload {
  const raw = bytes.toString("utf8").replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
  if (/\*\*\* ?START OF/i.test(raw)) return gutenberg(bytes, name);
  const body = raw.trim();
  return { title: plainTitle(body, name), author: "unknown", body };
}

/** META-INF/container.xml names the OPF, whose spine gives the reading order. */
function containerPath(files: Map<string, Buffer>): string {
  const xml = files.get("META-INF/container.xml")?.toString("utf8") ?? "";
  const full = xml.match(/full-path\s*=\s*"([^"]+)"/i)?.[1] ?? xml.match(/full-path\s*=\s*'([^']+)'/i)?.[1];
  if (!full) throw new Error("this epub has no META-INF/container.xml rootfile");
  return decodeURIComponent(full);
}

const attr = (tag: string, name: string) =>
  tag.match(new RegExp(`\\b${name}\\s*=\\s*"([^"]*)"`, "i"))?.[1] ??
  tag.match(new RegExp(`\\b${name}\\s*=\\s*'([^']*)'`, "i"))?.[1] ?? "";

const tagText = (xml: string, tag: string) =>
  decodeEntities(xml.match(new RegExp(`<${tag}\\b[^>]*>([\\s\\S]*?)</${tag}\\s*>`, "i"))?.[1] ?? "")
    .replace(/<[^>]*>/g, "")
    .replace(/\s+/g, " ")
    .trim();

/** A manifest href relative to the OPF's folder, URI-decoded, as the archive names it. */
function resolveHref(folder: string, href: string): string {
  const clean = decodeURIComponent(href.split("#")[0].split("?")[0]);
  return posix.normalize(clean.startsWith("/") ? clean.slice(1) : folder + clean);
}

interface ManifestItem {
  id: string;
  href: string;
  mediaType: string;
  properties: string;
}

function manifestItems(opf: string): ManifestItem[] {
  return (opf.match(/<item\b[^>]*>/gi) ?? []).map((tag) => ({
    id: attr(tag, "id"),
    href: attr(tag, "href"),
    mediaType: attr(tag, "media-type").toLowerCase(),
    properties: attr(tag, "properties").toLowerCase(),
  }));
}

/** The four image types a browser draws without a plugin; anything else is left out. */
const IMAGE_MIMES: Record<string, string> = {
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  png: "image/png",
  gif: "image/gif",
  webp: "image/webp",
};

/** Covers are worth a cache entry, not a 30 MiB upload add-on: a big one is dropped rather than truncated. */
export const COVER_MAX_BYTES = 600 * 1024;

/** EPUB 3 marks the cover with `properties`, EPUB 2 names it in a meta tag; a name is the last resort. */
function coverItem(items: ManifestItem[], opf: string): ManifestItem | undefined {
  const marked = items.find((item) => item.properties.split(/\s+/).includes("cover-image"));
  if (marked) return marked;
  const named = (opf.match(/<meta\b[^>]*>/gi) ?? [])
    .filter((tag) => attr(tag, "name").toLowerCase() === "cover")
    .map((tag) => attr(tag, "content"))[0];
  const byMeta = named ? items.find((item) => item.id === named) : undefined;
  if (byMeta) return byMeta;
  return items.find((item) => item.mediaType.startsWith("image/") && /cover/i.test(`${item.id} ${item.href}`));
}

/** The cover bytes under an allowed type, or nothing: a missing or broken cover must not fail the upload. */
function coverOf(files: Map<string, Buffer>, folder: string, items: ManifestItem[], opf: string): Upload["cover"] {
  try {
    const item = coverItem(items, opf);
    if (!item) return undefined;
    const byExt = IMAGE_MIMES[extname(item.href).slice(1).toLowerCase()];
    const mime = Object.values(IMAGE_MIMES).includes(item.mediaType) ? item.mediaType : byExt;
    if (!mime) return undefined;
    const bytes = files.get(resolveHref(folder, item.href));
    if (!bytes || !bytes.length || bytes.length > COVER_MAX_BYTES) return undefined;
    return { mime, bytes };
  } catch {
    return undefined;
  }
}

/** A spine document whose only text is its cover image's title or alt: the cover, never the book. */
function isCoverPage(item: ManifestItem, html: string, text: string, cover: ManifestItem | undefined): boolean {
  if (text.length >= 40) return false;
  return /cover/i.test(`${item.id} ${item.href}`) || (!!cover && html.includes(posix.basename(cover.href)));
}

function epub(bytes: Buffer, name: string): Upload {
  const files = unzipMap(bytes);
  const opfPath = containerPath(files);
  const opf = files.get(opfPath)?.toString("utf8");
  if (!opf) throw new Error(`this epub names ${opfPath} as its OPF but the archive has no such file`);
  const folder = opfPath.slice(0, opfPath.lastIndexOf("/") + 1);
  const items = manifestItems(opf);
  const byId = new Map(items.map((item) => [item.id, item]));
  const cover = coverItem(items, opf);
  const spine = [...opf.matchAll(/<itemref\b[^>]*>/gi)].map((m) => attr(m[0], "idref"));
  const parts = spine.flatMap((id) => {
    const item = byId.get(id);
    if (!item) return [];
    const html = files.get(resolveHref(folder, item.href))?.toString("utf8") ?? "";
    const text = htmlToText(html);
    return text && !isCoverPage(item, html, text, cover) ? [text] : [];
  });
  const joined = parts.join("\n\n").trim();
  // A Gutenberg epub brackets the book the same way its text files do, so the licence header and footer go.
  const body = /\*\*\* ?START OF/i.test(joined) ? gutenbergCore(joined).trim() : joined;
  return {
    title: tagText(opf, "dc:title") || plainTitle("", name) || "Untitled",
    author: tagText(opf, "dc:creator") || "unknown",
    body,
    cover: coverOf(files, folder, items, opf),
  };
}

export function parseUpload(name: string, bytes: Buffer): Upload {
  const ext = extname(name).toLowerCase();
  if (ext === ".txt" || ext === ".md") return textFile(bytes, name);
  if (ext === ".html" || ext === ".htm") {
    const body = htmlToText(bytes.toString("utf8").replace(/^\uFEFF/, ""));
    return { title: plainTitle(body, name), author: "unknown", body };
  }
  if (ext === ".epub") return epub(bytes, name);
  throw new Error(UNSUPPORTED(ext || name));
}
