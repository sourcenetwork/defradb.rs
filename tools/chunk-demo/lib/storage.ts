import { execFile } from "node:child_process";
import { cp, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { promisify } from "node:util";
import { gqlData } from "./defra.ts";
import { BINARY, DATA_DIR } from "./nodes.ts";

const run = promisify(execFile);
const CHUNK_COLLECTIONS = ["Book__body_chunk", "Article__body_chunk"];

export class StorageError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

/** The node locks its store, so the stats run on a copy. APFS clones make the copy instant. */
async function copyStore(src: string, dest: string) {
  if (process.platform === "darwin") {
    try {
      await run("cp", ["-c", "-R", src, dest]);
      return;
    } catch {}
  }
  await cp(src, dest, { recursive: true });
}

async function stats(): Promise<unknown> {
  const tmp = await mkdtemp(join(tmpdir(), "chunk-demo-storage-"));
  try {
    const copy = join(tmp, "db0");
    await copyStore(join(DATA_DIR, "db0"), copy);
    const args = ["--rootdir", copy, "--no-log-color", "--no-keyring", "storage", "stats", "--versions"];
    const { stdout } = await run(BINARY, args, { maxBuffer: 64 * 1024 * 1024 });
    return JSON.parse(stdout);
  } catch (e) {
    throw new StorageError(500, `storage stats failed: ${(e as Error).message}`);
  } finally {
    await rm(tmp, { recursive: true, force: true });
  }
}

async function chunkCounts(url: string): Promise<Record<string, number>> {
  const out: Record<string, number> = {};
  for (const name of CHUNK_COLLECTIONS) {
    const d = await gqlData(url, `query { ${name} { _docID } }`).catch(() => null);
    if (d) out[name] = d[name]?.length ?? 0;
  }
  return out;
}

let running: Promise<unknown> | null = null;

/** One snapshot at a time; a caller that arrives meanwhile gets the running one. */
export function snapshot(db0Url: string): Promise<unknown> {
  if (DATA_DIR === "") {
    throw new StorageError(400, "the storage view needs db0 on disk; this run keeps it in memory (CHUNK_DEMO_MEMORY=1)");
  }
  running ??= (async () => {
    const t0 = Date.now();
    try {
      const [s, counts] = await Promise.all([stats(), chunkCounts(db0Url)]);
      return { takenAt: new Date().toISOString(), ms: Date.now() - t0, stats: s, chunkCounts: counts };
    } finally {
      running = null;
    }
  })();
  return running;
}
