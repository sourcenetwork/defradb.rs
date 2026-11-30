import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { rest } from "./defra.ts";
import { OLLAMA_URL } from "./ollama.ts";

const REPO = resolve(import.meta.dirname, "..", "..", "..");
export const BINARY = process.env.DEFRADB_BIN ?? join(REPO, "target", "debug", "defradb");
const RUN_DIR = join(tmpdir(), `chunk-demo-${process.pid}`);
/** db0 keeps its data here across restarts; `CHUNK_DEMO_MEMORY=1` keeps it in memory instead. */
export const DATA_DIR = process.env.CHUNK_DEMO_MEMORY === "1"
  ? ""
  : resolve(process.env.CHUNK_DEMO_DATA ?? join(import.meta.dirname, "..", ".cache", "data"));
const LOG_LINES = 200;

/** A big book's add waits for every chunk's embedding, far past the node's 30 second query limit. */
function liftTimeouts(root: string) {
  const path = join(root, "config.yaml");
  if (!existsSync(path)) {
    writeFileSync(path, "api:\n  query_timeout: 0\n  request_timeout: 0\n");
    return;
  }
  // The first match of each is the api section's; acp has its own request_timeout further down.
  const text = readFileSync(path, "utf8")
    .replace(/\n  query_timeout: \d+/, "\n  query_timeout: 0")
    .replace(/\n  request_timeout: \d+/, "\n  request_timeout: 0");
  writeFileSync(path, text);
}

export interface DemoNode {
  name: string;
  port: number;
  url: string;
  root: string;
  proc: ChildProcess;
  addresses: string[];
  peerId: string;
  connected: boolean;
  log: string[];
  exited: string;
}

async function freePort(): Promise<number> {
  return new Promise((ok, fail) => {
    const s = createServer();
    s.once("error", fail);
    s.listen(0, "127.0.0.1", () => {
      const port = (s.address() as { port: number }).port;
      s.close(() => ok(port));
    });
  });
}

/** The peer ID inside a pinc ticket (`<id>@host:port`) or a libp2p multiaddr. */
export function peerIdOf(address: string): string {
  const p2p = address.match(/\/p2p\/([^/]+)/);
  if (p2p) return p2p[1];
  return address.split("@")[0];
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export class NodeManager {
  nodes: DemoNode[] = [];
  private seq = 0;

  get(name: string): DemoNode {
    const n = this.nodes.find((x) => x.name === name);
    if (!n) throw new Error(`no node named ${name}`);
    return n;
  }

  async start(persist = false): Promise<DemoNode> {
    if (!existsSync(BINARY)) {
      throw new Error(`defradb binary not found at ${BINARY}. Build it with --features pinc and set DEFRADB_BIN.`);
    }
    const name = `db${this.seq++}`;
    const port = await freePort();
    const onDisk = persist && DATA_DIR !== "";
    const root = join(onDisk ? DATA_DIR : RUN_DIR, name);
    mkdirSync(root, { recursive: true });
    liftTimeouts(root);
    const args = [
      "--rootdir", root, "--no-log-color", "start",
      "--url", `127.0.0.1:${port}`,
      "--no-keyring", "--store", onDisk ? "regolith" : "memory", "--no-telemetry",
      "--no-encryption", "--no-searchable-encryption", "--no-signing",
      "--p2p-transport", "pinc",
      "--embedding-url", `${OLLAMA_URL}/api`,
    ];
    const proc = spawn(BINARY, args, { stdio: ["ignore", "pipe", "pipe"] });
    const node: DemoNode = {
      name, port, url: `http://127.0.0.1:${port}`, root, proc,
      addresses: [], peerId: "", connected: true, log: [], exited: "",
    };
    const keep = (chunk: Buffer) => {
      for (const line of chunk.toString().split("\n")) {
        if (!line.trim()) continue;
        node.log.push(line);
        if (node.log.length > LOG_LINES) node.log.shift();
      }
    };
    proc.stdout!.on("data", keep);
    proc.stderr!.on("data", keep);
    proc.on("exit", (code, signal) => {
      node.exited = `exited with ${signal ?? code}`;
    });
    this.nodes.push(node);
    try {
      await this.waitReady(node);
    } catch (e) {
      await this.stop(name);
      throw e;
    }
    return node;
  }

  private async waitReady(node: DemoNode): Promise<void> {
    const deadline = Date.now() + 30000;
    while (Date.now() < deadline) {
      if (node.exited) throw new Error(`${node.name} ${node.exited}:\n${node.log.slice(-15).join("\n")}`);
      try {
        const info = (await rest(node.url, "GET", "/p2p/info")) as string[];
        if (info?.length) {
          node.addresses = info;
          node.peerId = peerIdOf(info[0]);
          return;
        }
      } catch {
        // not listening yet
      }
      await sleep(250);
    }
    throw new Error(`${node.name} did not start in 30s:\n${node.log.slice(-15).join("\n")}`);
  }

  async stop(name: string): Promise<void> {
    const n = this.get(name);
    this.nodes = this.nodes.filter((x) => x !== n);
    if (n.exited) return;
    n.proc.kill("SIGTERM");
    for (let i = 0; i < 40 && !n.exited; i++) await sleep(100);
    if (!n.exited) n.proc.kill("SIGKILL");
  }

  async stopAll(): Promise<void> {
    await Promise.all(this.nodes.map((n) => this.stop(n.name)));
  }

  /** `from` pushes its writes of `collections` to `to`, and replays what it already has. */
  async link(from: DemoNode, to: DemoNode, collections: string[]): Promise<void> {
    await rest(from.url, "POST", "/p2p/replicators", { Collections: collections, Addresses: to.addresses });
  }

  async unlink(from: DemoNode, to: DemoNode): Promise<void> {
    const reps = ((await rest(from.url, "GET", "/p2p/replicators")) ?? []) as { ID: string }[];
    for (const r of reps.filter((r) => r.ID === to.peerId)) {
      await rest(from.url, "DELETE", "/p2p/replicators", { ID: r.ID });
    }
  }

  async replicators(node: DemoNode): Promise<{ ID: string; Addresses?: string[]; Status?: number }[]> {
    return ((await rest(node.url, "GET", "/p2p/replicators")) ?? []) as any[];
  }
}
