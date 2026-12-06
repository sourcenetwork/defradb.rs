import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { deflateRawSync } from "node:zlib";
import { parseUpload, decodeEntities, htmlToText, COVER_MAX_BYTES, UNSUPPORTED } from "../lib/upload.ts";
import { unzip } from "../lib/zip.ts";
import { gutenbergCore, titlePage } from "../lib/gutenberg.ts";

interface ZipFile {
  name: string;
  text?: string;
  bytes?: Buffer;
  deflate?: boolean;
}

const crcTable = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(bytes: Buffer): number {
  let c = 0xffffffff;
  for (const b of bytes) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

/** A ZIP with no extra fields and no comment, which is all the reader has to understand. */
function makeZip(files: ZipFile[]): Buffer {
  const locals: Buffer[] = [];
  const centrals: Buffer[] = [];
  let at = 0;
  for (const f of files) {
    const name = Buffer.from(f.name, "utf8");
    const data = f.bytes ?? Buffer.from(f.text ?? "", "utf8");
    const packed = f.deflate ? deflateRawSync(data) : data;
    const method = f.deflate ? 8 : 0;
    const crc = crc32(data);
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0, 6);
    local.writeUInt16LE(method, 8);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(packed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0, 8);
    central.writeUInt16LE(method, 10);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(packed.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE(0, 38);
    central.writeUInt32LE(at, 42);
    locals.push(local, name, packed);
    centrals.push(central, name);
    at += local.length + name.length + packed.length;
  }
  const dir = Buffer.concat(centrals);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(files.length, 8);
  end.writeUInt16LE(files.length, 10);
  end.writeUInt32LE(dir.length, 12);
  end.writeUInt32LE(at, 16);
  return Buffer.concat([...locals, dir, end]);
}

const chapter = (title: string, ...paras: string[]) =>
  `<?xml version="1.0" encoding="utf-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head><title>${title}</title><style>p { margin: 0 }</style></head>
<body><h1>${title}</h1>${paras.map((p) => `<p>${p}</p>`).join("")}</body></html>`;

const EPUB = {
  mimetype: "application/epub+zip",
  container: `<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>`,
  // The manifest lists three, the spine reads two and one of them second.
  opf: `<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>The Long Way</dc:title>
    <dc:creator>Ada Lovelace</dc:creator>
  </metadata>
  <manifest>
    <item id="c1" href="text/one.xhtml" media-type="application/xhtml+xml"/>
    <item id="c2" href="text/two.xhtml" media-type="application/xhtml+xml"/>
    <item id="c3" href="text/never.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="c2"/>
    <itemref idref="c1"/>
  </spine>
</package>`,
  one: chapter("Second", "Rivers &amp; rain feed the sea.", "The delta grows."),
  two: chapter("First", "A spring starts it all."),
};

const epubBytes = () =>
  makeZip([
    { name: "mimetype", text: EPUB.mimetype },
    { name: "META-INF/container.xml", text: EPUB.container, deflate: true },
    { name: "OEBPS/content.opf", text: EPUB.opf, deflate: true },
    { name: "OEBPS/text/one.xhtml", text: EPUB.one, deflate: true },
    { name: "OEBPS/text/two.xhtml", text: EPUB.two, deflate: true },
  ]);

test("the zip reader walks stored and deflated entries", () => {
  const names = unzip(epubBytes()).map((e) => e.name);
  assert.deepEqual(names, ["mimetype", "META-INF/container.xml", "OEBPS/content.opf", "OEBPS/text/one.xhtml", "OEBPS/text/two.xhtml"]);
  const [mime, container] = unzip(epubBytes());
  assert.equal(mime.data.toString(), "application/epub+zip");
  assert.match(container.data.toString(), /full-path="OEBPS\/content.opf"/);
});

test("an epub reads its title, author and spine order, not the manifest's", () => {
  const book = parseUpload("The Long Way.epub", epubBytes());
  assert.equal(book.title, "The Long Way");
  assert.equal(book.author, "Ada Lovelace");
  const headings = book.body.split("\n\n").filter((b) => b.startsWith("# "));
  assert.deepEqual(headings, ["# First", "# Second"]);
  assert.ok(book.body.indexOf("# First") < book.body.indexOf("# Second"));
  assert.ok(book.body.includes("Rivers & rain feed the sea."));
  assert.ok(!book.body.includes("never"), "the manifest's unused item is not in the body");
});

test("html turns headings into # lines and decodes the common entities", () => {
  const html = `<html><body><script>var x = "<p>no</p>";</script>
    <style>.a { color: red }</style>
    <h2>A &amp; B</h2>
    <h3>Tiny &lt;note&gt;</h3>
    <p>One
       line &quot;here&quot; &#39;quoted&#39;.</p>
    <p>na&nbsp;nbsp &#8212; dash &#x2014; done</p>
    <div>a div</div><ul><li>an item</li></ul></body></html>`;
  assert.equal(
    htmlToText(html),
    "# A & B\n\n# Tiny <note>\n\nOne line \"here\" 'quoted'.\n\nna nbsp — dash — done\n\na div\n\nan item",
  );
});

test("entities decode by name and by code", () => {
  assert.equal(decodeEntities("&amp;&lt;&gt;&quot;&#39;"), "&<>\"'");
  assert.equal(decodeEntities("&#8212;&#x2014;&nbsp;"), "—— ");
  assert.equal(decodeEntities("&unknown; &amp"), "&unknown; &amp");
});

test("a plain text upload takes its title from its first heading", () => {
  const bytes = Buffer.from("\uFEFF# Rivers\n\nRivers start as threads of rain.\n\nA spring feeds the first channel.\n");
  const book = parseUpload("Rivers.md", bytes);
  assert.equal(book.title, "Rivers");
  assert.equal(book.author, "unknown");
  assert.equal(book.body, "# Rivers\n\nRivers start as threads of rain.\n\nA spring feeds the first channel.");
});

test("a text file with no heading takes the file name", () => {
  const book = parseUpload("the-sea.md", Buffer.from("Where a river meets the sea it slows.\n"));
  assert.equal(book.title, "the-sea");
  assert.equal(book.body, "Where a river meets the sea it slows.");
});

test("an html upload with no heading takes the file name and reports an unknown author", () => {
  const book = parseUpload("notes.html", Buffer.from("<p>just a paragraph</p>"));
  assert.equal(book.title, "notes");
  assert.equal(book.author, "unknown");
  assert.equal(book.body, "just a paragraph");
});

test("a Gutenberg text file is cleaned by the Gutenberg reader", () => {
  const raw = `The Project Gutenberg eBook of Rivers
Title: Rivers
Author: Nobody

*** START OF THE PROJECT GUTENBERG EBOOK RIVERS ***

CHAPTER I.

It was a river.

*** END OF THE PROJECT GUTENBERG EBOOK RIVERS ***
`;
  const book = parseUpload("rivers.txt", Buffer.from(raw));
  assert.equal(book.title, "Rivers");
  assert.equal(book.author, "Nobody");
  assert.equal(book.body, "# CHAPTER I.\n\nIt was a river.");
});

test("a Gutenberg text with a chapter number over its title and a contents list keeps both right", () => {
  const raw = `*** START OF THE PROJECT GUTENBERG EBOOK 99 ***

[Illustration]

A River Story

by Ada Rivers

A RIVER EDITION

Contents

 CHAPTER I.     The Spring
 CHAPTER II.    The Delta
 CHAPTER III.   The Sea


CHAPTER I.
The Spring

Water starts it all.

CHAPTER II.
The Delta

The river grows wide.

CHAPTER III.
The Sea

It ends in salt.

*** END OF THE PROJECT GUTENBERG EBOOK 99 ***
`;
  const book = parseUpload("story.txt", Buffer.from(raw));
  assert.equal(book.title, "A River Story");
  assert.equal(book.author, "Ada Rivers");
  const blocks = book.body.split("\n\n");
  // The contents rows are one chapter line each, so they stay separate plain paragraphs and never headings.
  assert.deepEqual(blocks.slice(5, 8), ["CHAPTER I. The Spring", "CHAPTER II. The Delta", "CHAPTER III. The Sea"]);
  assert.deepEqual(
    blocks.filter((b) => b.startsWith("# ")),
    ["# CHAPTER I. The Spring", "# CHAPTER II. The Delta", "# CHAPTER III. The Sea"],
  );
  assert.ok(blocks.includes("Water starts it all."));
});

test("a Gutenberg file with no header takes its title and author from the title page", () => {
  const raw = `*** START OF THE PROJECT GUTENBERG EBOOK 99 ***

A River Story

by Ada Rivers

*** END OF THE PROJECT GUTENBERG EBOOK 99 ***
`;
  const book = parseUpload("from-the-shelf.txt", Buffer.from(raw));
  assert.equal(book.title, "A River Story");
  assert.equal(book.author, "Ada Rivers");
});

test("a `by` in the prose is not an author, so the file name still names the book", () => {
  const raw = `*** START OF THE PROJECT GUTENBERG EBOOK 99 ***

A river is fed
by many small streams that run downhill.

*** END OF THE PROJECT GUTENBERG EBOOK 99 ***
`;
  const book = parseUpload("rivers.txt", Buffer.from(raw));
  assert.equal(book.title, "rivers");
  assert.equal(book.author, "unknown");
});

test("a title page whose lines wrap under a lone `by` names the book and skips its illustration plates", () => {
  const raw = `*** START OF THE PROJECT GUTENBERG EBOOK 99 ***

[Illustration:

  GEORGE ALLEN
    PUBLISHER

  LONDON
    ]

        PRIDE.
          and
      PREJUDICE

         by

     Jane Austen,

  with a Preface by
  George Saintsbury

*** END OF THE PROJECT GUTENBERG EBOOK 99 ***
`;
  const book = parseUpload("from-the-shelf.txt", Buffer.from(raw));
  assert.equal(book.title, "Pride and Prejudice");
  assert.equal(book.author, "Jane Austen");
  assert.deepEqual(titlePage(gutenbergCore(raw)), { title: "Pride and Prejudice", author: "Jane Austen" });
});

const gutenbergText = (header: string) => `*** START OF THE PROJECT GUTENBERG EBOOK 99 ***
${header}
CHAPTER I.

It was a river.

*** END OF THE PROJECT GUTENBERG EBOOK 99 ***
`;

test("a Title: and Author: header still wins over the title page", () => {
  const book = parseUpload(
    "rivers.txt",
    Buffer.from(gutenbergText("\nby Ada Rivers\n\nOther Rivers\n\nTitle: Rivers\nAuthor: Nobody\n")),
  );
  assert.equal(book.title, "Rivers");
  assert.equal(book.author, "Nobody");
});

test("an unsupported extension names the file type and the ones we read", () => {
  assert.throws(() => parseUpload("scan.pdf", Buffer.from("%PDF-1.4")), (e: Error) => {
    assert.equal(e.message, "unsupported file type: .pdf (use .txt, .md, .html or .epub)");
    return true;
  });
  assert.equal(UNSUPPORTED(".rtf"), "unsupported file type: .rtf (use .txt, .md, .html or .epub)");
});

const PNG = Buffer.from("89504e470d0a1a0a0000000d49484452", "hex");

const epubWith = (manifest: string, extra: ZipFile[] = [], metadata = "") =>
  makeZip([
    { name: "mimetype", text: EPUB.mimetype },
    { name: "META-INF/container.xml", text: EPUB.container, deflate: true },
    {
      name: "OEBPS/content.opf",
      text: `<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>The Long Way</dc:title>
    <dc:creator>Ada Lovelace</dc:creator>${metadata}
  </metadata>
  <manifest>
    <item id="c1" href="text/one.xhtml" media-type="application/xhtml+xml"/>
    ${manifest}
  </manifest>
  <spine><itemref idref="c1"/></spine>
</package>`,
      deflate: true,
    },
    { name: "OEBPS/text/one.xhtml", text: EPUB.one, deflate: true },
    ...extra,
  ]);

const coverFile = (name = "OEBPS/images/cover.png"): ZipFile => ({ name, bytes: PNG, deflate: true });

/** Every cover test also asserts the book reads the same book, so a cover never costs the text. */
const assertBook = (upload: ReturnType<typeof parseUpload>) => {
  assert.equal(upload.title, "The Long Way");
  assert.ok(upload.body.includes("Rivers & rain feed the sea."));
};

test("an EPUB 3 cover-image property names the cover", () => {
  const upload = parseUpload(
    "c.epub",
    epubWith('<item id="img" href="images/cover.png" media-type="image/png" properties="cover-image"/>', [coverFile()]),
  );
  assertBook(upload);
  assert.equal(upload.cover?.mime, "image/png");
  assert.deepEqual(upload.cover?.bytes, PNG);
});

test("an EPUB 2 meta cover names the manifest id", () => {
  const upload = parseUpload(
    "c.epub",
    epubWith(
      '<item id="art" href="images/art.png" media-type="image/png"/>',
      [coverFile("OEBPS/images/art.png")],
      '\n    <meta name="cover" content="art"/>',
    ),
  );
  assertBook(upload);
  assert.equal(upload.cover?.mime, "image/png");
  assert.deepEqual(upload.cover?.bytes, PNG);
});

test("with no marker the file name decides: a cover in the id or href is the cover", () => {
  const upload = parseUpload(
    "c.epub",
    epubWith('<item id="cover-img" href="images/front.jpg" media-type="image/jpeg"/>', [coverFile("OEBPS/images/front.jpg")]),
  );
  assert.equal(upload.cover?.mime, "image/jpeg");
  const byHref = parseUpload(
    "c.epub",
    epubWith('<item id="img7" href="images/the-cover.png" media-type="image/png"/>', [coverFile("OEBPS/images/the-cover.png")]),
  );
  assert.equal(byHref.cover?.mime, "image/png");
});

test("a cover named item that is not an image is ignored", () => {
  const upload = parseUpload(
    "c.epub",
    epubWith('<item id="cover" href="text/cover.xhtml" media-type="application/xhtml+xml"/>'),
  );
  assertBook(upload);
  assert.equal(upload.cover, undefined);
});

test("a cover image over the size limit is skipped, not truncated", () => {
  const big = Buffer.concat([PNG, Buffer.alloc(COVER_MAX_BYTES, 7)]);
  const upload = parseUpload(
    "c.epub",
    epubWith('<item id="img" href="images/cover.png" media-type="image/png" properties="cover-image"/>', [
      { name: "OEBPS/images/cover.png", bytes: big, deflate: true },
    ]),
  );
  assertBook(upload);
  assert.equal(upload.cover, undefined);
  const atLimit = parseUpload(
    "c.epub",
    epubWith('<item id="img" href="images/cover.png" media-type="image/png" properties="cover-image"/>', [
      { name: "OEBPS/images/cover.png", bytes: Buffer.alloc(COVER_MAX_BYTES, 7), deflate: true },
    ]),
  );
  assert.equal(atLimit.cover?.bytes.length, COVER_MAX_BYTES);
});

test("a cover type no browser draws is left out", () => {
  const upload = parseUpload(
    "c.epub",
    epubWith('<item id="img" href="images/cover.svg" media-type="image/svg+xml" properties="cover-image"/>', [
      { name: "OEBPS/images/cover.svg", text: "<svg xmlns='http://www.w3.org/2000/svg'/>", deflate: true },
    ]),
  );
  assertBook(upload);
  assert.equal(upload.cover, undefined);
});

test("a missing cover file is not an error: the book still uploads", () => {
  const upload = parseUpload(
    "c.epub",
    epubWith('<item id="img" href="images/cover.png" media-type="image/png" properties="cover-image"/>'),
  );
  assertBook(upload);
  assert.equal(upload.cover, undefined);
});

/** The Gutenberg epubs carry the same licence header and footer as their text files, in spine documents of their own. */
const gutenbergEpub = () =>
  makeZip([
    { name: "mimetype", text: EPUB.mimetype },
    { name: "META-INF/container.xml", text: EPUB.container, deflate: true },
    {
      name: "OEBPS/content.opf",
      text: `<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>The Long Way</dc:title>
    <dc:creator>Ada Lovelace</dc:creator>
  </metadata>
  <manifest>
    <item id="img" href="images/cover.png" media-type="image/png" properties="cover-image"/>
    <item id="cover-page" href="text/cover.xhtml" media-type="application/xhtml+xml"/>
    <item id="hdr" href="text/header.xhtml" media-type="application/xhtml+xml"/>
    <item id="c1" href="text/one.xhtml" media-type="application/xhtml+xml"/>
    <item id="ftr" href="text/footer.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="cover-page"/>
    <itemref idref="hdr"/>
    <itemref idref="c1"/>
    <itemref idref="ftr"/>
  </spine>
</package>`,
      deflate: true,
    },
    { name: "OEBPS/images/cover.png", bytes: PNG, deflate: true },
    {
      name: "OEBPS/text/cover.xhtml",
      // A cover page carries a word or two of its own, and that word is not the first line of the book.
      text: `<html><head><title>"Cover"</title></head><body><div class="cover"><img src="../images/cover.png" alt="Cover"/></div><p>Cover</p></body></html>`,
      deflate: true,
    },
    {
      name: "OEBPS/text/header.xhtml",
      text: chapter(
        "The Project Gutenberg eBook of The Long Way",
        "This eBook is for the use of anyone anywhere at no cost.",
        "*** START OF THE PROJECT GUTENBERG EBOOK THE LONG WAY ***",
      ),
      deflate: true,
    },
    {
      name: "OEBPS/text/footer.xhtml",
      // The marker opens the footer, as Gutenberg prints it: the licence text after it is what the cut removes.
      text: `<html><head><title>The full Project Gutenberg License</title></head><body>
<p>*** END OF THE PROJECT GUTENBERG EBOOK THE LONG WAY ***</p>
<h1>The full Project Gutenberg License</h1>
<p>Creating the works from print editions not protected by U.S. copyright law.</p></body></html>`,
      deflate: true,
    },
    { name: "OEBPS/text/one.xhtml", text: EPUB.one, deflate: true },
  ]);

test("a Gutenberg epub drops its cover page and the licence around the markers", () => {
  const upload = parseUpload("The Long Way.epub", gutenbergEpub());
  assert.equal(upload.title, "The Long Way");
  assert.equal(upload.author, "Ada Lovelace");
  assert.ok(!upload.body.includes("\"Cover\""), "the cover page's title text is not the book");
  assert.ok(!/^Cover\b/m.test(upload.body), "the cover page's own word is not the book either");
  assert.ok(!upload.body.includes("Project Gutenberg License"), "the licence footer is gone");
  assert.ok(!upload.body.includes("This eBook is for the use"), "the licence header is gone");
  assert.ok(!upload.body.includes("***"), "the marker lines are gone");
  assert.ok(upload.body.includes("# Second"), "chapter headings survive the cut");
  assert.ok(upload.body.includes("Rivers & rain feed the sea."));
});

/** The real thing: an EPUB 3 from Gutenberg with a cover image and a spine pair of licence pages. */
const FRANK = process.env.FRANK_EPUB ?? "/private/tmp/claude-501/s/370796205046/scratchpad/epubs/frank.epub";

test("Frankenstein's epub opens on the book, not on its cover or licence", { skip: !existsSync(FRANK) && "no frank.epub here" }, () => {
  const upload = parseUpload("frank.epub", readFileSync(FRANK));
  assert.equal(upload.title, "Frankenstein; or, The modern Prometheus");
  assert.equal(upload.author, "Mary Wollstonecraft Shelley");
  const head = upload.body.slice(0, 300);
  assert.match(head, /Letter 1|Frankenstein/);
  assert.ok(!/Project Gutenberg eBook of/i.test(head), "the licence header is not the opening");
  assert.ok(!upload.body.includes("Project Gutenberg License"));
  assert.ok(!upload.body.includes("\"Cover\""), "the cover image's alt text is not book text");
});
