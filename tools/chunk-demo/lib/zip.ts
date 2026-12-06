import { inflateRawSync } from "node:zlib";

export interface ZipEntry {
  name: string;
  data: Buffer;
}

const EOCD = 0x06054b50;
const CENTRAL = 0x02014b50;
const LOCAL = 0x04034b50;
const EOCD_MIN = 22;
const MAX_COMMENT = 0xffff;

/** The end-of-central-directory record, found from the tail since a comment may follow it. */
function eocd(bytes: Buffer): number {
  const first = Math.max(0, bytes.length - EOCD_MIN - MAX_COMMENT);
  for (let at = bytes.length - EOCD_MIN; at >= first; at--) {
    if (bytes.readUInt32LE(at) === EOCD) return at;
  }
  throw new Error("not a ZIP file: no end-of-central-directory record");
}

/** Every stored or deflated entry of a ZIP archive, inflated. Zip64 archives are refused. */
export function unzip(bytes: Buffer): ZipEntry[] {
  const end = eocd(bytes);
  const total = bytes.readUInt16LE(end + 10);
  let at = bytes.readUInt32LE(end + 16);
  const out: ZipEntry[] = [];
  for (let i = 0; i < total; i++) {
    if (bytes.readUInt32LE(at) !== CENTRAL) throw new Error("not a ZIP file: bad central directory entry");
    const method = bytes.readUInt16LE(at + 10);
    const packed = bytes.readUInt32LE(at + 20);
    const nameLen = bytes.readUInt16LE(at + 28);
    const extraLen = bytes.readUInt16LE(at + 30);
    const commentLen = bytes.readUInt16LE(at + 32);
    const name = bytes.toString("utf8", at + 46, at + 46 + nameLen);
    const local = bytes.readUInt32LE(at + 42);
    if (bytes.readUInt32LE(local) !== LOCAL) throw new Error(`not a ZIP file: bad local header for ${name}`);
    const dataAt = local + 30 + bytes.readUInt16LE(local + 26) + bytes.readUInt16LE(local + 28);
    const raw = bytes.subarray(dataAt, dataAt + packed);
    if (method === 0) out.push({ name, data: Buffer.from(raw) });
    else if (method === 8) out.push({ name, data: inflateRawSync(raw) });
    else throw new Error(`ZIP entry ${name} uses compression method ${method}; only stored and deflate are read`);
    at += 46 + nameLen + extraLen + commentLen;
  }
  return out;
}

/** The archive as a map, plus a decoded-name lookup since OPF hrefs are URI-encoded. */
export function unzipMap(bytes: Buffer): Map<string, Buffer> {
  const map = new Map<string, Buffer>();
  for (const e of unzip(bytes)) {
    map.set(e.name, e.data);
    const decoded = decodeURIComponent(e.name);
    if (!map.has(decoded)) map.set(decoded, e.data);
  }
  return map;
}
