import { afterAll, expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { buildsOf, closure } from "./cargo-closure.ts";

// A throwaway workspace: crates/<name>/Cargo.toml for each entry, a root manifest.
const roots: string[] = [];
afterAll(() => roots.forEach((root) => rmSync(root, { recursive: true, force: true })));

function workspace(root: string, crates: Record<string, string>) {
  const dir = mkdtempSync(join(tmpdir(), "closure-"));
  roots.push(dir);
  const write = (path: string, text: string) => {
    mkdirSync(dirname(join(dir, path)), { recursive: true });
    writeFileSync(join(dir, path), text);
  };
  write("Cargo.toml", root);
  for (const [name, text] of Object.entries(crates)) write(`crates/g/${name}/Cargo.toml`, `[package]\nname = "${name}"\nversion = "0.1.0"\n${text}`);
  return dir;
}

const names = (dirs: string[]) => dirs.map((dir) => dir.replace("crates/g/", ""));

test("a crate reached with default features off and none on is still built, and so are its dependencies", async () => {
  const dir = workspace("[workspace]\n", {
    top: `[dependencies]\nmid = { path = "../mid", default-features = false }`,
    mid: `[dependencies]\nleaf = { path = "../leaf" }`,
    leaf: "",
  });
  expect(names(await closure([{ name: "top" }], "native", dir))).toEqual(["leaf", "mid", "top"]);
});

test("an optional dependency is built only when a feature switches it on", async () => {
  const dir = workspace("[workspace]\n", {
    top: `[features]\ndefault = []\nextra = ["dep:opt"]\n[dependencies]\nopt = { path = "../opt", optional = true }`,
    opt: "",
  });
  expect(names(await closure([{ name: "top" }], "native", dir))).toEqual(["top"]);
  expect(names(await closure([{ name: "top", features: ["extra"] }], "native", dir))).toEqual(["opt", "top"]);
  expect(names(await closure([{ name: "top", defaultFeatures: false, features: ["extra"] }], "native", dir))).toEqual(["opt", "top"]);
});

test("an optional dependency no dep: names is a feature of its own", async () => {
  const dir = workspace("[workspace]\n", {
    top: `[dependencies]\nopt = { path = "../opt", optional = true }`,
    opt: "",
  });
  expect(names(await closure([{ name: "top" }], "native", dir))).toEqual(["top"]);
  expect(names(await closure([{ name: "top", features: ["opt"] }], "native", dir))).toEqual(["opt", "top"]);
});

test("a dependency named in several tables has the features of every mention", async () => {
  const dir = workspace("[workspace]\n", {
    top: `[dependencies]\nmid = { path = "../mid", features = ["one"] }\n[dev-dependencies]\nmid = { path = "../mid", features = ["two"] }`,
    mid: `[features]\none = ["dep:a"]\ntwo = ["dep:b"]\n[dependencies]\na = { path = "../a", optional = true }\nb = { path = "../b", optional = true }`,
    a: "",
    b: "",
  });
  expect(names(await closure([{ name: "top", dev: true }], "native", dir))).toEqual(["a", "b", "mid", "top"]);
  // Without tests only the plain table's features count.
  expect(names(await closure([{ name: "top" }], "native", dir))).toEqual(["a", "mid", "top"]);
  // Optional in one table and not in another: always on.
  const both = workspace("[workspace]\n", {
    top: `[dependencies]\nopt = { path = "../opt", optional = true }\n[target.'cfg(unix)'.dependencies]\nopt = { path = "../opt" }`,
    opt: "",
  });
  expect(names(await closure([{ name: "top" }], "native", both))).toEqual(["opt", "top"]);
});

test("a weak feature on a dependency that is not optional applies", async () => {
  const dir = workspace("[workspace]\n", {
    top: `[features]\nnative = ["mid?/native"]\n[dependencies]\nmid = { path = "../mid", default-features = false }`,
    mid: `[features]\nnative = ["dep:a"]\n[dependencies]\na = { path = "../a", optional = true }`,
    a: "",
  });
  expect(names(await closure([{ name: "top", features: ["native"] }], "native", dir))).toEqual(["a", "mid", "top"]);
  expect(names(await closure([{ name: "top" }], "native", dir))).toEqual(["mid", "top"]);
});

test("a weak feature on an optional dependency waits for the dependency to be on", async () => {
  const dir = workspace("[workspace]\n", {
    top: `[features]\nnative = ["mid?/native"]\nmid = ["dep:mid"]\n[dependencies]\nmid = { path = "../mid", optional = true, default-features = false }`,
    mid: `[features]\nnative = ["dep:a"]\n[dependencies]\na = { path = "../a", optional = true }`,
    a: "",
  });
  expect(names(await closure([{ name: "top", defaultFeatures: false, features: ["native"] }], "native", dir))).toEqual(["top"]);
  expect(names(await closure([{ name: "top", defaultFeatures: false, features: ["native", "mid"] }], "native", dir))).toEqual(["a", "mid", "top"]);
});

test("workspace inheritance keeps the defaults when either side leaves them on", async () => {
  const root = `[workspace]\n[workspace.dependencies]\nmid = { path = "crates/g/mid", default-features = false }`;
  const dir = workspace(root, {
    off: `[dependencies]\nmid = { workspace = true }`,
    on: `[dependencies]\nmid = { workspace = true, default-features = true }`,
    mid: `[features]\ndefault = ["dep:a"]\n[dependencies]\na = { path = "../a", optional = true }`,
    a: "",
  });
  expect(names(await closure([{ name: "off" }], "native", dir))).toEqual(["mid", "off"]);
  expect(names(await closure([{ name: "on" }], "native", dir))).toEqual(["a", "mid", "on"]);
});

test("a target table counts for its own target only, and a [patch] path stands for the registry name", async () => {
  const root = `[workspace]\n[patch.crates-io]\nreg = { path = "crates/g/reg" }`;
  const dir = workspace(root, {
    top: `[dependencies]\nreg = "1"\n[target.'cfg(target_arch = "wasm32")'.dependencies]\nweb = { path = "../web" }\n[target.'cfg(not(target_arch = "wasm32"))'.dependencies]\nnative = { path = "../native" }`,
    reg: "",
    web: "",
    native: "",
  });
  expect(names(await closure([{ name: "top" }], "native", dir))).toEqual(["native", "reg", "top"]);
  expect(names(await closure([{ name: "top" }], "wasm32", dir))).toEqual(["reg", "top", "web"]);
});

test("--features crate/feature turns the feature on in that crate, with or without -p for it", async () => {
  const dir = workspace("[workspace]\n", {
    top: `[dependencies]\ndb = { path = "../db", default-features = false }`,
    db: `[features]\np2p = ["dep:net"]\n[dependencies]\nnet = { path = "../net", optional = true }`,
    net: "",
  });
  const builds = buildsOf({ run: "cargo test -p top --features db/p2p" });
  expect(names(await closure(builds, "native", dir))).toEqual(["db", "net", "top"]);
  const own = buildsOf({ run: "cargo check -p db --features db/p2p" });
  expect(own[0].features).toEqual(["p2p"]);
  expect(names(await closure(own, "native", dir))).toEqual(["db", "net"]);
});

test("buildsOf reads the cargo lines of a job, with tests only where cargo compiles them", () => {
  const job = {
    steps: [
      { run: "cargo clippy -p a --all-targets -- -D warnings" },
      { run: "cargo check -p b --no-default-features --features x,y --lib" },
      { run: "echo not cargo\nCARGO_INCREMENTAL=0 cargo nextest run --cargo-profile super-dev -p c -p d" },
      { run: "cargo build -p e \\\n  --features z" },
    ],
  };
  expect(buildsOf(job).map(({ name, features, defaultFeatures, dev }) => [name, features, defaultFeatures, dev])).toEqual([
    ["a", [], true, true],
    ["b", ["x", "y"], false, false],
    ["c", [], true, true],
    ["d", [], true, true],
    ["e", ["z"], true, false],
  ]);
});
