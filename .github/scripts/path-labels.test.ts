import { expect, test } from "bun:test";
import { existsSync, statSync } from "node:fs";
import { buildsOf, closure } from "./cargo-closure.ts";
import { runs } from "./gate-expr.ts";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const labelStep = jobs["path-labels"].steps.find((step: { id?: string }) => step.id === "decide");
const scopeStep = jobs["ci-scope"].steps.find((step: { id?: string }) => step.id === "decide");
const runLabels = new Function("context", "github", "core", `return (async () => {
${labelStep.with.script}
})();`);
const runScope = new Function("context", "github", "core", `return (async () => {
${scopeStep.with.script}
})();`);

type File = string | { filename: string; previous_filename?: string };
const listed = (files: File[]) =>
  files.map((file) => typeof file === "string" ? { filename: file } : { previous_filename: null, ...file });

type Stack = { number: number; position: number; size: number };

type RunOptions = {
  files?: File[];
  labels?: string[];
  stack?: Stack;
  stackFiles?: File[] | null;
  listError?: Error;
};

// The job's token is read-only: the mocked API has no label or issue write at
// all, so any attempt to write to the pull request throws.
async function labels(options: RunOptions = {}) {
  const { files = [], labels = [], stack, stackFiles = [], listError } = options;
  const outputs: Record<string, string> = {};
  const warnings: string[] = [];
  const infos: string[] = [];
  const summary: string[] = [];
  let listedCalls = 0;
  let compared = 0;
  const writer = {
    addHeading: (text: string) => { summary.push(text); return writer; },
    addRaw: (text: string) => { summary.push(text); return writer; },
    write: async () => {},
  };
  await runLabels(
    {
      repo: { owner: "o", repo: "r" },
      eventName: "pull_request",
      payload: {
        pull_request: {
          number: 11,
          labels: labels.map((name) => ({ name })),
          head: { sha: "head" },
          base: { repo: { default_branch: "main" } },
          stack,
        },
      },
    },
    {
      rest: {
        pulls: {
          listFiles: async () => {
            listedCalls++;
            if (listError) throw listError;
            return { data: listed(files) };
          },
        },
        repos: {
          compareCommitsWithBasehead: async ({ basehead }: { basehead: string }) => {
            compared++;
            expect(basehead).toBe("main...head");
            return { data: { files: stackFiles === null ? undefined : listed(stackFiles) } };
          },
        },
      },
      paginate: async (list: (args: unknown) => Promise<{ data: unknown }>, args: unknown) => (await list(args)).data,
    },
    {
      info: (message: string) => infos.push(message),
      warning: (message: string) => warnings.push(message),
      setOutput: (name: string, value: string) => { outputs[name] = value; },
      summary: writer,
    },
  );
  return { outputs, warnings, infos, summary: summary.join("\n"), listed: listedCalls, compared };
}

const wantedFor = async (file: string) => JSON.parse((await labels({ files: [file] })).outputs.labels) as string[];

test("a single pull request touching a testo scenario requests every client that can run it", async () => {
  const result = await labels({ files: ["tools/integration-test/tests/testo/query.rs"] });
  // The proofs crate's registry names testo scenarios by path, so lean and
  // conformance resolve them too.
  expect(JSON.parse(result.outputs.labels)).toEqual([
    "ci:conformance", "ci:lean", "ci:testo-cli", "ci:testo-go-http", "ci:testo-in-process", "ci:testo-rust-http",
  ]);
  expect(result.outputs.has_labels).toBe("true");
  expect(result.listed).toBe(1);
  expect(result.compared).toBe(0);
});

test("the labels go to the job summary and output, never to the pull request", async () => {
  const result = await labels({ files: [".github/testo/known-failures/go-http.txt"] });
  expect(result.summary).toContain("`ci:testo-go-http`");
  expect(result.outputs.labels).toBe('["ci:testo-go-http"]');
  // The mocked API holds no write method: a write would have thrown.
  expect(result.warnings).toEqual([]);
  expect(jobs["path-labels"].permissions).toEqual({ contents: "read", "pull-requests": "read" });
});

// Each path below is a real file of the repository that a queue-only job reads;
// the labels listed must be among those requested.
const pinned: [string, string[]][] = [
  ["crates/entry-points/cli/src/commands/start/server_acp_embedded.rs", ["ci:feature-checks", "ci:feature-tests"]],
  ["crates/entry-points/cli/src/commands/start/server_acp.rs", ["ci:feature-tests"]],
  ["crates/entry-points/cli/src/cli.rs", ["ci:feature-tests"]],
  ["crates/entry-points/cli/src/commands/start/purge.rs", ["ci:feature-tests"]],
  ["crates/entry-points/cli/src/logging/mod.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/src/embedded_vera.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/src/embedded_vera_switch.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/src/vera_config.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/src/peer_key.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/src/access_hooks.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/tests/integration.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/tests/integration/access_hooks.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/tests/integration/se_owner.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/tests/custom_crdt/replication.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/tests/write_validation_once.rs", ["ci:feature-tests"]],
  ["crates/entry-points/defra-node/tests/unit/peer_keyring.rs", ["ci:feature-tests"]],
  ["crates/entry-points/ffi/src/backup/tests.rs", ["ci:feature-checks"]],
  ["crates/database/db/src/backup/access.rs", ["ci:feature-checks"]],
  ["crates/database/db/tests/database/backup_import.rs", ["ci:feature-checks"]],
  ["crates/building-blocks/inputs/src/embeddings.rs", ["ci:wasm", "ci:feature-checks"]],
  ["crates/foundation/workers/src/lib.rs", ["ci:wasm", "ci:feature-checks"]],
  ["crates/engine/vera-delegation/src/lib.rs", ["ci:wasm", "ci:feature-checks", "ci:feature-tests"]],
  ["crates/database/db/tests/merge/push_docs_selected_stop.rs", ["ci:lean"]],
  ["crates/database/db/tests/merge/push_docs_selection.rs", ["ci:lean"]],
  ["tools/integration-test/go-action-gate/gate.go", ["ci:testo-go-http"]],
  ["tools/integration-test/go-action-gate/build.sh", ["ci:testo-go-http"]],
  ["tools/go-convert/store/store.go", ["ci:go-convert", "ci:testo-in-process"]],
  ["tools/lenses/rust_wasm32_copy/src/lib.rs", ["ci:go-convert", "ci:testo-cli", "ci:testo-go-http", "ci:testo-in-process", "ci:testo-legacy", "ci:testo-rust-http"]],
  ["crates/foundation/defra-version/src/lib.rs", ["ci:go-convert", "ci:integration", "ci:testo-go-http", "ci:testo-legacy"]],
  ["tools/integration-test/tests/legacy/main.rs", ["ci:testo-legacy"]],
  ["tools/integration-test/src/lib.rs", ["ci:feature-tests", "ci:testo-in-process"]],
  ["tools/perf/src/lib.rs", ["ci:wasm"]],
  ["crates/engine/vera/src/dac.rs", ["ci:feature-checks", "ci:feature-tests", "ci:wasm"]],
  // orbis is built natively by release-full (feature-checks). It reaches wasm32
  // only through kms's optional threshold feature, which db leaves off.
  ["crates/building-blocks/orbis/src/lib.rs", ["ci:feature-checks"]],
  [".github/testo/known-failures/in-process.txt", ["ci:testo-in-process"]],
  [".github/testo/known-failures/in-process-secondary-index.txt", ["ci:testo-in-process"]],
  ["proofs/anchor-baseline.txt", ["ci:lean"]],
  ["proofs/README.md", ["ci:lean"]],
  ["proofs/survey/INDEX.md", ["ci:lean"]],
  ["proofs/verify-all.sh", ["ci:lean"]],
  ["proofs/tla/Acp.tla", ["ci:conformance", "ci:lean"]],
  ["crates/foundation/keyring/src/lib.rs", ["ci:feature-checks", "ci:feature-tests"]],
  ["crates/database/replication-filter/src/lib.rs", ["ci:feature-checks", "ci:feature-tests"]],
  ["vendor/pinc/src/lib.rs", ["ci:feature-checks", "ci:feature-tests"]],
  // pg-compat is a feature of cli (release-full), built by both feature jobs.
  ["crates/database/pg-compat/src/lib.rs", ["ci:feature-checks", "ci:feature-tests"]],
  // Sources the proofs crate parses or imports.
  ["crates/database/p2p/src/sync/manager/pending.rs", ["ci:lean", "ci:conformance"]],
  ["crates/database/pinc/src/stream_protocols.rs", ["ci:lean", "ci:conformance"]],
  ["crates/surfaces/p2p-adapter/src/retry.rs", ["ci:lean", "ci:conformance"]],
  ["crates/engine/storage/src/stores/retry_info.rs", ["ci:lean", "ci:conformance"]],
  ["crates/engine/query/src/error.rs", ["ci:lean", "ci:conformance", "ci:wasm"]],
  ["crates/engine/storage/src/corekv/errors.rs", ["ci:lean", "ci:conformance", "ci:wasm"]],
  ["tools/defra-harness/src/lib.rs", ["ci:integration", "ci:feature-tests", "ci:testo-cli", "ci:testo-go-http", "ci:testo-in-process", "ci:testo-legacy", "ci:testo-rust-http"]],
];

test("a cargo -p name@version spec resolves to the workspace package with that name", async () => {
  const builds = buildsOf({ run: "cargo check -p keyring@0.5.0 --features yubikey" });
  expect(builds.map((build) => build.name)).toEqual(["keyring@0.5.0"]);
  expect(await closure(builds)).toContain("crates/foundation/keyring");
  // The feature-checks job's keyring commands name the workspace 0.5.0 package
  // explicitly, beside the registry keyring 3.6.3 the CLI depends on.
  const jobBuilds = buildsOf(jobs["feature-checks"]);
  expect(jobBuilds.map((build) => build.name)).toContain("keyring@0.5.0");
  expect(await closure(jobBuilds)).toContain("crates/foundation/keyring");
});

test("each pinned path requests the jobs that run it", async () => {
  for (const [file, wanted] of pinned) {
    expect(await Bun.file(file).exists()).toBe(true);
    const found = await wantedFor(file);
    expect([file, found.filter((label) => wanted.includes(label))]).toEqual([file, [...wanted].sort()]);
  }
});

// Every crate directory in a derived set must request its job, from its
// sources and from its tests.
async function expectRequested(what: string, dirs: string[], wanted: string[]) {
  expect(dirs.length).toBeGreaterThan(20);
  for (const dir of dirs) {
    // A tools crate's test targets are named one by one by the rules, so only
    // its sources are probed.
    for (const file of dir.startsWith("crates/") ? [`${dir}/src/lib.rs`, `${dir}/tests/any.rs`] : [`${dir}/src/lib.rs`]) {
      expect([what, file, await wantedFor(file)]).toEqual([what, file, expect.arrayContaining(wanted)]);
    }
  }
}

// What defra-wasm (with and without default features), vera and car compile for
// wasm32, written out so that a closure that loses a crate fails here rather
// than agreeing with the rules it derives. db reaches blockstore and kms with
// default features off; orbis sits behind kms's optional threshold feature.
const wasmCrates = [
  "crates/building-blocks/acp-contract", "crates/building-blocks/car", "crates/building-blocks/chunk-split", "crates/building-blocks/crdt",
  "crates/building-blocks/document", "crates/building-blocks/identity", "crates/building-blocks/inputs",
  "crates/building-blocks/telemetry", "crates/building-blocks/zanzibar", "crates/database/db",
  "crates/database/kms", "crates/database/views", "crates/engine/acp", "crates/engine/blockstore", "crates/engine/datastore",
  "crates/engine/query", "crates/engine/storage", "crates/engine/vera", "crates/engine/vera-delegation",
  "crates/foundation/crypto", "crates/foundation/cursor", "crates/foundation/defra-core",
  "crates/foundation/edge", "crates/foundation/events", "crates/foundation/lens", "crates/foundation/pieces",
  "crates/foundation/prolly", "crates/foundation/schema", "crates/foundation/workers",
  "crates/surfaces/wasm", "tools/perf",
];

test("every crate the wasm job builds requests it", async () => {
  // The job's own commands: defra-wasm with and without default features, vera and car.
  const builds = buildsOf(jobs["wasm-check"]);
  expect(builds.map((build) => build.name).sort()).toEqual(expect.arrayContaining(["car", "defra-wasm", "vera"]));
  const dirs = await closure(builds, "wasm32");
  expect(dirs).toEqual(wasmCrates);
  await expectRequested("wasm", wasmCrates, ["ci:wasm"]);
  for (const file of ["crates/engine/blockstore/src/lib.rs", "crates/database/kms/src/lib.rs"]) {
    expect([file, await wantedFor(file)]).toEqual([file, expect.arrayContaining(["ci:wasm"])]);
  }
});

test("every crate the feature jobs build requests them, with the optional ones their features switch on", async () => {
  for (const [job, label] of [["feature-checks", "ci:feature-checks"], ["feature-tests", "ci:feature-tests"]]) {
    const builds = buildsOf(jobs[job]);
    expect(builds.length).toBeGreaterThan(5);
    const dirs = await closure(builds);
    // Each is reached only through a feature the job passes (release-full turns
    // on postgres, embedded-vera the vera crates), a dependency of one of
    // those, or the [patch] path vendor/pinc.
    for (const dir of [
      "crates/database/pg-compat", "crates/engine/vera-delegation", "crates/foundation/keyring",
      "crates/database/replication-filter", "vendor/pinc",
    ]) {
      expect([job, dir, dirs.includes(dir)]).toEqual([job, dir, true]);
    }
    await expectRequested(job, dirs, [label]);
  }
});

// The files git tracks, as the conformance prose test lists them.
function trackedFiles() {
  const listing = Bun.spawnSync(["git", "ls-files", "-z"]).stdout.toString();
  return listing.split("\0").filter(Boolean);
}

test("every file the conformance prose test reads requests lean and conformance", async () => {
  const wanted = ["ci:lean", "ci:conformance"];
  // The crates the lean and conformance jobs compile.
  const builds = [...buildsOf(jobs["lean-conformance"]), ...buildsOf(jobs.conformance)];
  expect(builds.map((build) => build.name)).toContain("conformance");
  await expectRequested("proofs", await closure(builds), wanted);
  // The scope of every_source_file_named_in_prose_resolves, read from its source,
  // so the test fails when that scope changes.
  const source = await Bun.file("proofs/src/anchor/prose.rs").text();
  const start = source.indexOf("fn every_source_file_named_in_prose_resolves");
  expect(start).toBeGreaterThan(0);
  const scope = source.slice(source.indexOf("for path in &tracked {", start), source.indexOf("let Ok(text)", start));
  // The whole selection, whitespace aside, so that any change to it (another
  // root, a name, a different test) fails here and is read against the rules.
  expect(scope.replace(/\s+/g, " ").trim()).toBe(
    'for path in &tracked { let prose = path.starts_with("proofs/") || *path == "SURVEY.md"; ' +
    'let docs = path.starts_with("crates/") || path.starts_with("tools/"); ' +
    "if !(prose || docs) || is_fixture(path) { continue; }",
  );
  const roots = [...scope.matchAll(/starts_with\("([^"]+)"\)/g)].map((match) => match[1]).sort();
  const named = [...scope.matchAll(/== "([^"]+)"/g)].map((match) => match[1]);
  expect(roots).toEqual(["crates/", "proofs/", "tools/"]);
  expect(named).toEqual(["SURVEY.md"]);
  // The rule covers the parsed roots, not just the files tracked today: a new
  // directory under each root requests both, and a path outside them and the
  // other rules requests neither.
  for (const root of roots) {
    expect([root, await wantedFor(`${root}zz-new-dir/src/lib.rs`)]).toEqual([root, expect.arrayContaining(wanted)]);
  }
  expect(await wantedFor("SURVEY.md")).toEqual(expect.arrayContaining(wanted));
  for (const outside of ["docs/zz.md", ".github/workflows/zz.yml", "deny.toml", "SURVEY.txt", "zz/crates/x.rs"]) {
    expect([outside, await wantedFor(outside)]).toEqual([outside, []]);
  }
  let read = 0;
  for (const file of trackedFiles()) {
    if (!roots.some((root) => file.startsWith(root)) && !named.includes(file)) continue;
    read++;
    expect([file, await wantedFor(file)]).toEqual([file, expect.arrayContaining(wanted)]);
  }
  expect(read).toBeGreaterThan(1000);
});

// native-consumer's scope, on a single pull request.
const nativeStep = Bun.YAML.parse(await Bun.file(".github/workflows/native-consumer.yml").text())
  .jobs.scope.steps.find((step: { id?: string }) => step.id === "decide");
const runNative = new Function("context", "github", "core", `return (async () => {
${nativeStep.with.script}
})();`);

const ownFile = ".github/workflows/native-consumer.yml";

async function nativeScope(files: string[]) {
  const outputs: Record<string, string> = {};
  await runNative(
    {
      eventName: "pull_request",
      repo: { owner: "o", repo: "r" },
      payload: {
        action: "opened",
        pull_request: {
          number: 1,
          labels: [],
          head: { ref: "fredcarle/feat/a-change", sha: "head" },
          base: { repo: { default_branch: "main" } },
        },
      },
    },
    {
      rest: { pulls: { listFiles: async () => ({ data: files.map((filename) => ({ filename, previous_filename: null, patch: "" })) }) } },
      paginate: async (list: (args: unknown) => Promise<{ data: unknown }>, args: unknown) => (await list(args)).data,
    },
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  return { run: outputs.run === "true", ciApproval: outputs.ci_approval === "true" };
}

test("native-consumer yields to CI's approval for exactly the paths path-labels labels", async () => {
  // Each tracked file beside the consumer's own file, so that the run is its own
  // whatever the file: the consumer yields when, and only when, CI asks. Yielding
  // for an unlabelled path would strand the run; not yielding for a labelled one
  // would ask for two approvals.
  const files = trackedFiles().filter((file) => file !== ownFile);
  expect(files.length).toBeGreaterThan(1000);
  let yielded = 0;
  for (const file of files) {
    const asked = (await nativeScope([ownFile, file])).ciApproval;
    if (asked) yielded++;
    expect([file, asked]).toEqual([file, (await wantedFor(file)).length > 0]);
  }
  expect(yielded).toBeGreaterThan(1000);
});

test("a pull request of the consumer's own files and labelled paths takes one approval, CI's", async () => {
  // Own files alone wait on the consumer's own deployment.
  expect(await nativeScope([ownFile])).toEqual({ run: true, ciApproval: false });
  expect(await nativeScope([ownFile, "docs/a.md", ".github/scripts/ci-timings.py"])).toEqual({ run: true, ciApproval: false });
  // Beside a path path-labels labels, CI asks and the consumer yields to it.
  for (const file of [
    "crates/database/db/src/lib.rs",
    "tools/integration-test/tests/testo/query.rs",
    "tools/code-shape/src/main.rs",
    ".github/testo/known-failures/go-http.txt",
    ".github/testo/divergences.txt",
    "SURVEY.md",
  ]) {
    expect([file, (await nativeScope([ownFile, file])).ciApproval]).toEqual([file, true]);
    expect([file, (await wantedFor(file)).length > 0]).toEqual([file, true]);
  }
  // The root pins are workspace code too: CI asks for every job for them.
  expect((await nativeScope(["Cargo.lock"])).ciApproval).toBe(true);
  expect((await wantedFor("Cargo.lock")).length).toBeGreaterThan(10);
});

// Whether ci-scope asks for any job on top of what every pull request runs.
const asks = (outputs: Record<string, string>) => {
  const { car_format, ...run } = JSON.parse(outputs.run);
  return outputs.testo === "true" || Object.values(run).some(Boolean);
};

test("every label a rule requests runs a job in ci-scope", async () => {
  const all = JSON.parse((await labels({ files: Array.from({ length: 3000 }, (_, i) => `docs/${i}.md`) })).outputs.labels);
  expect(all.length).toBeGreaterThan(10);
  for (const label of all) {
    expect([label, asks(await scope([label]))]).toEqual([label, true]);
  }
});

test("an unrelated path requests no label", async () => {
  const result = await labels({ files: ["README.md", "docs/book/src/lib.md"] });
  expect(JSON.parse(result.outputs.labels)).toEqual([]);
  expect(result.outputs.has_labels).toBe("false");
});

test("a label already on the pull request is still part of the answer, and nothing is written", async () => {
  const result = await labels({
    files: [".github/testo/known-failures/go-http.txt"],
    labels: ["ci:testo-go-http"],
  });
  expect(JSON.parse(result.outputs.labels)).toEqual(["ci:testo-go-http"]);
  expect(result.outputs.has_labels).toBe("true");
});

test("a lower member of a stack needs no job and reads no diff", async () => {
  for (const position of [1, 2]) {
    const result = await labels({
      files: ["tools/integration-test/tests/testo/query.rs"],
      stack: { number: 9, position, size: 3 },
    });
    expect(JSON.parse(result.outputs.labels)).toEqual([]);
    expect(result.outputs.has_labels).toBe("false");
    expect(result.listed).toBe(0);
    expect(result.compared).toBe(0);
  }
});

test("the top of a stack answers from the whole stack's diff against the default branch", async () => {
  const result = await labels({
    files: ["docs/README.md"],
    stackFiles: ["docs/README.md", ".github/testo/known-failures/go-http.txt"],
    stack: { number: 9, position: 3, size: 3 },
  });
  expect(JSON.parse(result.outputs.labels)).toEqual(["ci:testo-go-http"]);
  expect(result.compared).toBe(1);
  expect(result.listed).toBe(0);
});

test("a renamed file's old path also counts", async () => {
  const result = await labels({
    files: [{ filename: "docs/new.md", previous_filename: ".github/testo/known-failures/go-http.txt" }],
  });
  expect(JSON.parse(result.outputs.labels)).toEqual(["ci:testo-go-http"]);
});

test("a file list at its cap may hide a path, so every queue job is requested", async () => {
  const stack = await labels({
    stack: { number: 9, position: 3, size: 3 },
    stackFiles: Array.from({ length: 300 }, (_, i) => `docs/${i}.md`),
  });
  const all = JSON.parse(stack.outputs.labels);
  expect(all).toEqual([...all].sort());
  expect(all).toContain("ci:testo-in-process");
  expect(all).toContain("ci:go-convert");
  expect(stack.summary).toContain("at its cap");
  const single = await labels({ files: Array.from({ length: 3000 }, (_, i) => `docs/${i}.md`) });
  expect(JSON.parse(single.outputs.labels)).toEqual(all);
});

test("a diff read failure requests every job, fails closed for approval and does not fail the job", async () => {
  const result = await labels({ listError: new Error("502 Bad Gateway") });
  const all = JSON.parse((await labels({ files: Array.from({ length: 3000 }, (_, i) => `docs/${i}.md`) })).outputs.labels);
  expect(all.length).toBeGreaterThan(10);
  expect(JSON.parse(result.outputs.labels)).toEqual(all);
  expect(result.outputs.has_labels).toBe("true");
  expect(result.outputs.status).toBe("failed");
  expect(result.warnings.join()).toContain("could not read changed files");
  // The job summary says why every job is requested, as it does for a cap.
  expect(result.summary).toContain("could not be read, so every job is requested");
  expect(jobs["path-labels"]["continue-on-error"]).toBe(true);
});

test("a compare without a file list is an unknown diff: every job is requested", async () => {
  const result = await labels({ stack: { number: 9, position: 3, size: 3 }, stackFiles: null });
  expect(result.outputs.status).toBe("ok");
  expect(JSON.parse(result.outputs.labels)).toContain("ci:wasm");
  expect(JSON.parse(result.outputs.labels)).toContain("ci:testo-in-process");
});

test("a finished read reports ok, a lower stack member included", async () => {
  expect((await labels({ files: ["README.md"] })).outputs.status).toBe("ok");
  expect((await labels({ stack: { number: 9, position: 1, size: 3 } })).outputs.status).toBe("ok");
});

async function scope(pathLabels: string[] = [], stack?: Stack, prLabels: string[] = []) {
  const outputs: Record<string, string> = {};
  const previous = process.env.PATH_LABELS;
  process.env.PATH_LABELS = JSON.stringify(pathLabels);
  try {
    await runScope(
      {
        eventName: "pull_request",
        sha: "commit",
        repo: { owner: "o", repo: "r" },
        payload: {
          pull_request: { labels: prLabels.map((name) => ({ name })), stack },
        },
      },
      { rest: { git: { getCommit: async () => ({ data: { tree: { sha: "tree" } } }) } } },
      { info: () => {}, warning: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
    );
  } finally {
    if (previous === undefined) delete process.env.PATH_LABELS;
    else process.env.PATH_LABELS = previous;
  }
  return outputs;
}

test("ci-scope runs a path-derived job in the same run, though no label event ever fires", async () => {
  const goHttp = await scope(["ci:testo-go-http"]);
  expect(goHttp.single).toBe("true");
  expect(goHttp.testo).toBe("true");
  expect(goHttp.testo_clients).toBe("go-http");
  expect(goHttp.go).toBe("true");
  expect(goHttp.binaries).toBe("true");
  expect(JSON.parse(goHttp.run).feature_checks).toBe(false);

  const checks = await scope(["ci:feature-checks"]);
  expect(JSON.parse(checks.run).feature_checks).toBe(true);
  expect(JSON.parse(checks.run).feature_tests).toBe(false);
});

test("ci:testo-in-process runs both in-process lanes alone, and alongside a client label without repeating them", async () => {
  const inProcess = await scope(["ci:testo-in-process"]);
  expect(inProcess.testo).toBe("true");
  expect(inProcess.testo_clients).toBe("in-process,in-process-secondary-index");
  const both = await scope(["ci:testo-in-process", "ci:testo-go-http"]);
  expect(both.testo_clients).toBe("in-process,in-process-secondary-index,go-http");
  const full = await scope([], undefined, ["ci:full", "ci:testo-in-process"]);
  expect(full.testo_clients.split(",").filter((client) => client === "in-process")).toEqual(["in-process"]);
});

test("path labels last for one run: only the labels on the pull request persist", async () => {
  const labelled = await scope([], undefined, ["ci:feature-checks"]);
  expect(JSON.parse(labelled.run).feature_checks).toBe(true);
  const unlabelled = await scope([]);
  expect(JSON.parse(unlabelled.run).feature_checks).toBe(false);
});

test("ci-scope ignores path labels below the top of a stack", async () => {
  const outputs = await scope(["ci:testo-go-http"], { number: 9, position: 1, size: 3 });
  expect(outputs.single).toBe("true");
  expect(outputs.testo).toBe("false");
  expect(JSON.parse(outputs.run).feature_checks).toBe(false);
});

const nativeJobs = Bun.YAML.parse(await Bun.file(".github/workflows/native-consumer.yml").text()).jobs;
const approvedJobs = Bun.YAML.parse(await Bun.file(".github/workflows/ci-approved.yml").text()).jobs;

const kinds = {
  single: { ref: "fredcarle/feat/a-change", labels: [], repo: "o/r" },
  top: { ref: "fredcarle/feat/a-change", labels: [], repo: "o/r", stack: { number: 9, position: 3, size: 3 } },
  lower: { ref: "fredcarle/feat/a-change", labels: [], repo: "o/r", stack: { number: 9, position: 1, size: 3 } },
  fork: { ref: "someone/feat/a-change", labels: [], repo: "someone/r" },
  batch: { ref: "fredcarle/chore/batch-3", labels: [], repo: "o/r" },
  labelled: { ref: "fredcarle/feat/a-change", labels: ["ci:feature-checks"], repo: "o/r" },
} as const;
type Kind = keyof typeof kinds;

// What path-labels' outputs read as in a dependent job's `needs`: a job that
// crashed or never ran leaves every output empty.
const outcomes = {
  none: { status: "ok", has_labels: "false", labels: "[]" },
  labels: { status: "ok", has_labels: "true", labels: '["ci:wasm"]' },
  failed: { status: "failed", has_labels: "true", labels: '["ci:wasm"]' },
  crashed: { status: "", has_labels: "", labels: "" },
} as const;
type Outcome = keyof typeof outcomes;

function contextFor(kind: Kind, outcome: Outcome, native = { run: "true", ci_approval: "false" }, gate = false) {
  const { ref, labels, repo, ...rest } = kinds[kind];
  const stack = "stack" in rest ? rest.stack : null;
  return {
    github: {
      event_name: "pull_request",
      repository: "o/r",
      event: { pull_request: { stack, labels: labels.map((name) => ({ name })), head: { ref, repo: { full_name: repo } } } },
    },
    needs: { "path-labels": { outputs: outcomes[outcome] }, scope: { outputs: native } },
    inputs: { gate },
  };
}

test("CI's approval gate asks for every run that bills a runner, and for every run whose diff it could not read", () => {
  for (const kind of Object.keys(kinds) as Kind[]) {
    for (const outcome of Object.keys(outcomes) as Outcome[]) {
      const expected = kind !== "lower" && (["batch", "labelled"].includes(kind) || outcome !== "none");
      const ctx = contextFor(kind, outcome);
      expect([kind, outcome, runs(jobs.approval.if, ctx)]).toEqual([kind, outcome, expected]);
      // A cancelled run never decides.
      expect(runs(jobs.approval.if, ctx, { cancelled: true })).toBe(false);
      // A failed upstream job (path-labels crashing) must not stop the gate deciding.
      expect([kind, outcome, runs(jobs.approval.if, ctx, { failed: true })]).toEqual([kind, outcome, expected]);
    }
  }
  expect(jobs.approval.needs).toContain("path-labels");
  expect(jobs["ci-scope"].needs).toContain("path-labels");
  expect(jobs["path-labels"].outputs.status).toContain("steps.decide.outputs.status");
});

test("native-consumer waits on CI's one approval whenever CI asks, and on its own only when CI does not", () => {
  for (const kind of Object.keys(kinds) as Kind[]) {
    for (const outcome of Object.keys(outcomes) as Outcome[]) {
      for (const ciApproval of ["true", "false"]) {
        // The scope only says CI asks when path-labels does; the pair is not a state.
        if (ciApproval === "true" && outcome === "none") continue;
        const native = { run: "true", ci_approval: ciApproval };
        const ctx = contextFor(kind, outcome, native);
        const waits = runs(nativeJobs.approval.if, ctx);
        // A cancelled run never decides: the gate must not outlive its run.
        expect(runs(nativeJobs.approval.if, ctx, { cancelled: true })).toBe(false);
        // A failed earlier job (path-labels itself) does not stop the gate deciding.
        expect(runs(nativeJobs.approval.if, ctx, { failed: true })).toBe(waits);
        // A lower member runs no suite and waits for nothing; run=false skips the gate.
        expect([kind, outcome, ciApproval, waits]).toEqual([kind, outcome, ciApproval, kind !== "lower"]);
        expect(runs(nativeJobs.approval.if, contextFor(kind, outcome, { run: "false", ci_approval: ciApproval }))).toBe(false);
        if (!waits) continue;
        const gate = runs(nativeJobs.approval.with.gate, ctx);
        const inputs = contextFor(kind, outcome, native, gate);
        const ownGate = runs(approvedJobs.gate.if, inputs);
        const check = runs(approvedJobs.check.if, inputs);
        // Exactly one way of waiting, never both and never neither.
        expect([kind, outcome, ciApproval, ownGate !== check]).toEqual([kind, outcome, ciApproval, true]);
        const ciAsks = runs(jobs.approval.if, contextFor(kind, outcome));
        if (kind === "fork") expect(ownGate).toBe(true);
        else if (ciApproval === "true" && outcome !== "none") {
          // CI asks (a read it made, or one it failed): its approval is the only one.
          expect([kind, outcome, ciAsks, ownGate, check]).toEqual([kind, outcome, true, false, true]);
        } else if (["batch", "labelled"].includes(kind)) {
          expect([kind, outcome, ciAsks, ownGate, check]).toEqual([kind, outcome, true, false, true]);
        } else if (outcome === "none") {
          // CI asks for nothing, so the run waits on its own deployment.
          expect([kind, ciAsks, ownGate]).toEqual([kind, false, true]);
        }
        // A check that waits on CI's approval always has an approval to wait on.
        if (check) expect([kind, outcome, ciApproval, ciAsks]).toEqual([kind, outcome, ciApproval, true]);
      }
    }
  }
});

test("a workspace path no rule names requests every job, and a path outside workspace code none", async () => {
  const every = JSON.parse((await labels({ files: Array.from({ length: 3000 }, (_, i) => `docs/${i}.md`) })).outputs.labels);
  expect(every.length).toBeGreaterThan(10);
  for (const file of [
    "crates/foo/new-crate/src/lib.rs",
    "crates/foo/new-crate/Cargo.toml",
    "vendor/new-crate/src/lib.rs",
    "tools/lens-host/src/main.rs",
    "tools/ffi-test/src/main.rs",
    "Cargo.toml",
    "Cargo.lock",
  ]) {
    expect([file, await wantedFor(file)]).toEqual([file, every]);
  }
  // A crate moved or deleted is named by its old path too.
  const moved = await labels({ files: [{ filename: "docs/moved.md", previous_filename: "crates/foo/gone/src/lib.rs" }] });
  expect(JSON.parse(moved.outputs.labels)).toEqual(every);
  for (const file of ["README.md", "docs/book/src/lib.md", ".github/workflows/other.yml", "deny.toml", "justfile"]) {
    expect([file, await wantedFor(file)]).toEqual([file, []]);
  }
  // Tooling crates the prose test reads request lean and conformance, not every job.
  for (const file of ["tools/code-shape/src/main.rs", "tools/vector-bench/src/lib.rs", "SURVEY.md"]) {
    expect([file, await wantedFor(file)]).toEqual([file, ["ci:conformance", "ci:lean"]]);
  }
  // So do the README of crates/ and of each level: only the prose test reads them.
  const readmes = ["crates/README.md", ...new Bun.Glob("crates/*/README.md").scanSync(".")];
  expect(readmes.length).toBeGreaterThan(5);
  for (const file of readmes) {
    expect([file, await wantedFor(file)]).toEqual([file, ["ci:conformance", "ci:lean"]]);
  }
  // A crate's own README is part of the crate.
  expect((await wantedFor("crates/database/db/README.md")).length).toBeGreaterThan(2);
});

test("only testo test edits request the go-http and cli testo lanes; a core crate edit requests neither", async () => {
  // Scope decision for #4683: no core-crate to lane mapping, beyond the harness
  // paths and the defra-version pin (which the Go binaries are built from).
  for (const file of [
    "tools/integration-test/tests/testo/query.rs",
    "tools/integration-test/tests/testo/mutation/update/field_kinds/register_values.rs",
    "tools/integration-test/tests/testo/zz_new_scenario.rs",
  ]) {
    expect([file, await wantedFor(file)]).toEqual([file, expect.arrayContaining(["ci:testo-go-http", "ci:testo-cli"])]);
  }
  for (const file of [
    "crates/database/db/src/lib.rs",
    "crates/surfaces/http/src/lib.rs",
    "crates/entry-points/cli/src/cli.rs",
    "crates/entry-points/ffi/src/lib.rs",
    "crates/database/db/src/backup/access.rs",
    "crates/engine/query/src/error.rs",
  ]) {
    const found = await wantedFor(file);
    expect([file, found.filter((label) => label.startsWith("ci:testo-") || label === "ci:integration")]).toEqual([file, []]);
  }
});
