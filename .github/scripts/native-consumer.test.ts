import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/native-consumer.yml").text());
const decide = jobs.scope.steps.find((step: { id?: string }) => step.id === "decide");
const runScope = new Function("context", "github", "core", `return (async () => {
${decide.with.script}
})();`);

type Stack = { number: number; position: number; size: number };

type Options = { labels?: string[]; headRef?: string; action?: string; label?: string; stack?: Stack; baseRef?: string; stackFiles?: File[] };

type File = string | { filename: string; patch?: string };

const listed = (files: File[]) =>
  files.map((file) => typeof file === "string" ? { filename: file, previous_filename: null, patch: "" } : { previous_filename: null, ...file });

let lastOutputs: Record<string, string> = {};

async function scope(files: File[], options: Options = {}): Promise<string> {
  const { labels = [], headRef = "fredcarle/feat/a-change", action = "opened", label = "", stack, baseRef = "main", stackFiles = files } = options;
  const outputs: Record<string, string> = {};
  await runScope(
    {
      eventName: "pull_request",
      payload: {
        action,
        label: label ? { name: label } : undefined,
        pull_request: {
          number: 1,
          labels: labels.map((name) => ({ name })),
          head: { ref: headRef, sha: "head" },
          base: { ref: baseRef, repo: { default_branch: "main" } },
          stack,
        },
      },
    },
    {
      rest: {
        pulls: { listFiles: async () => ({ data: listed(files) }) },
        repos: {
          compareCommitsWithBasehead: async ({ basehead }: { basehead: string }) => {
            expect(basehead).toBe("main...head");
            return { data: { files: listed(stackFiles) } };
          },
        },
      },
      paginate: async (list: (...args: unknown[]) => Promise<{ data: unknown }>, ...args: unknown[]) => (await list(...args)).data,
    },
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  lastOutputs = outputs;
  return outputs.run;
}

test("a middle pull request of a stack qualifies nothing, labels and provider changes included", async () => {
  for (const position of [1, 2]) {
    const stack = { number: 9, position, size: 3 };
    const baseRef = "fredcarle/feat/below";
    expect(await scope(["crates/engine/vera/src/lib.rs"], { stack, baseRef })).toBe("false");
    expect(await scope(["crates/db/src/lib.rs"], { stack, baseRef, labels: ["ci:full"] })).toBe("false");
    expect(await scope(["crates/db/src/lib.rs"], { stack, baseRef, labels: ["ci:lean"], action: "labeled", label: "ci:lean" })).toBe("false");
  }
});

test("the bottom of a stack, based on main, qualifies only with ci:full", async () => {
  const stack = { number: 9, position: 1, size: 3 };
  expect(await scope(["crates/db/src/lib.rs"], { stack, labels: ["ci:full"] })).toBe("true");
  expect(await scope(["crates/db/src/lib.rs"], { stack, labels: ["ci:full"], action: "labeled", label: "ci:full" })).toBe("true");
  expect(await scope(["docs/README.md"], { stack, labels: ["ci:full"] })).toBe("false");
  // Unlabelled, the top qualifies a provider change in the bottom: once.
  expect(await scope(["crates/engine/vera/src/lib.rs"], { stack })).toBe("false");
  expect(await scope(["crates/engine/vera/src/lib.rs"], { stack, labels: ["ci:lean"] })).toBe("false");
});

test("the top of a stack qualifies a provider change made below it", async () => {
  const stack = { number: 9, position: 3, size: 3 };
  const baseRef = "fredcarle/feat/below";
  // The top's own diff is docs only; the stack's diff against main holds the provider.
  expect(await scope(["docs/README.md"], { stack, baseRef, stackFiles: ["docs/README.md", "crates/engine/vera/src/lib.rs"] })).toBe("true");
  expect(await scope(["docs/README.md"], { stack, baseRef, stackFiles: ["docs/README.md", "crates/db/src/lib.rs"] })).toBe("false");
  expect(await scope(["docs/README.md"], { stack, baseRef, labels: ["ci:full"], stackFiles: ["docs/README.md", "crates/db/src/lib.rs"] })).toBe("true");
});

test("a single pull request that changes the Vera provider is still qualified", async () => {
  // ci.yml builds no verad and its queue runs only create_gate and the provider's
  // unit tests, so these cases run nowhere else.
  for (const file of [
    "crates/engine/vera/src/vera_rs/provider.rs",
    "tools/integration-test/tests/vera/node_builder.rs",
    "crates/entry-points/cli/src/commands/start/server_acp.rs",
    "crates/entry-points/defra-node/src/node_builder.rs",
    "crates/entry-points/cli/Cargo.toml",
    "crates/entry-points/defra-node/Cargo.toml",
    "crates/engine/vera-embedded/Cargo.toml",
    ".github/scripts/native-consumer.py",
  ]) {
    expect(await scope([file])).toBe("true");
  }
});

test("a single pull request that changes neither the provider nor what this builds skips it", async () => {
  for (const file of ["crates/db/src/lib.rs", "docs/README.md", "crates/engine/acp/src/lib.rs"]) {
    expect(await scope([file])).toBe("false");
  }
});

test("ci:full qualifies whatever the change", async () => {
  expect(await scope(["crates/db/src/lib.rs"], { labels: ["ci:full"] })).toBe("true");
});

test("a ci:<job> label leaves a pull request single: only a provider change qualifies", async () => {
  for (const label of ["ci:lean", "ci:wasm", "ci:testo-go-http"]) {
    expect(await scope(["crates/db/src/lib.rs"], { labels: [label] })).toBe("false");
    expect(await scope(["crates/db/src/lib.rs"], { labels: [label], action: "labeled", label })).toBe("false");
    expect(await scope(["crates/engine/vera/src/lib.rs"], { labels: [label] })).toBe("true");
  }
});

test("an unrelated label qualifies nothing, not even the provider", async () => {
  const label = { action: "labeled", label: "human review" };
  expect(await scope(["crates/engine/vera/src/lib.rs"], label)).toBe("false");
});

test("a single pull request that moves the vera.rs pins in the root manifests is still qualified", async () => {
  const lock = '@@ -9001,7 +9001,7 @@\n [[package]]\n name = "vera-rs"\n-version = "0.4.1"\n+version = "0.4.2"';
  expect(await scope([{ filename: "Cargo.lock", patch: lock }])).toBe("true");
  const toml = '@@ -320,3 +320,3 @@\n [patch."https://github.com/sourcenetwork/vera.rs"]\n-vera = { git = "x", rev = "a" }\n+vera = { git = "x", rev = "b" }';
  expect(await scope([{ filename: "Cargo.toml", patch: toml }])).toBe("true");
  // A diff too large for GitHub to show may hide a pin.
  expect(await scope([{ filename: "Cargo.lock" }])).toBe("true");
  const other = '@@ -10,7 +10,7 @@\n [[package]]\n name = "tokio"\n-version = "1.40.0"\n+version = "1.41.0"';
  expect(await scope([{ filename: "Cargo.lock", patch: other }])).toBe("false");
});

test("CI's own approval covers a single pull request whose provider paths path-labels asks queue jobs for", async () => {
  const gate = (files: File[], options: Options = {}) => scope(files, options).then(() => lastOutputs.ci_approval);
  for (const file of [
    "crates/engine/vera/src/lib.rs",
    "crates/engine/vera-embedded/src/lib.rs",
    "crates/entry-points/cli/src/main.rs",
    "crates/entry-points/defra-node/Cargo.toml",
    "tools/integration-test/tests/vera/main.rs",
  ]) {
    expect([file, await gate([file])]).toEqual([file, "true"]);
  }
  // The workflow's own files have no path-labels rule, so they keep this workflow's own gate.
  expect(await gate([".github/scripts/native-consumer.py"])).toBe("false");
  // The root manifests are workspace code: path-labels asks for every queue job
  // for them, so CI's approval covers a pin change too.
  const lock = '@@ -9001,7 +9001,7 @@\n [[package]]\n name = "vera-rs"\n-version = "0.4.1"\n+version = "0.4.2"';
  expect(await gate([{ filename: "Cargo.lock", patch: lock }])).toBe("true");
  // A pull request of the workflow's own file and workspace code takes the one CI approval.
  expect(await gate([".github/scripts/native-consumer.py", "crates/database/db/src/lib.rs"])).toBe("true");
  // A pull request that runs the suite already carries a ci: label, which the gate reads.
  expect(await gate(["crates/engine/vera/src/lib.rs"], { labels: ["ci:full"] })).toBe("false");
  expect(jobs.approval.with.gate).toContain("needs.scope.outputs.ci_approval != 'true'");
});
