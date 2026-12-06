import { extname, posix } from "node:path";
import { cleanGutenberg, gutenbergCore, titlePage } from "./gutenberg.ts";
import { unzipMap } from "./zip.ts";

export interface Upload {
  title: string;
  author: string;
  body: string;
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

function epub(bytes: Buffer, name: string): Upload {
  const files = unzipMap(bytes);
  const opfPath = containerPath(files);
  const opf = files.get(opfPath)?.toString("utf8");
  if (!opf) throw new Error(`this epub names ${opfPath} as its OPF but the archive has no such file`);
  const folder = opfPath.slice(0, opfPath.lastIndexOf("/") + 1);
  const manifest = new Map<string, string>();
  for (const tag of opf.match(/<item\b[^>]*>/gi) ?? []) manifest.set(attr(tag, "id"), attr(tag, "href"));
  const spine = [...opf.matchAll(/<itemref\b[^>]*>/gi)].map((m) => attr(m[0], "idref"));
  const parts = spine
    .map((id) => {
      const href = manifest.get(id);
      if (!href) return "";
      return htmlToText(files.get(resolveHref(folder, href))?.toString("utf8") ?? "");
    })
    .filter(Boolean);
  return {
    title: tagText(opf, "dc:title") || plainTitle("", name) || "Untitled",
    author: tagText(opf, "dc:creator") || "unknown",
    body: parts.join("\n\n").trim(),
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
