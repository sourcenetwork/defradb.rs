import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const decide = jobs["ci-scope"].steps.find((step) => step.id === "decide");
const gate = jobs["merge-gate"];
const check = gate.steps.find((step) => step.name === "Check every queue job");
const runScope = new Function("context", "github", "core", `return (async () => {
${decide.with.script}
})();`);

const heavyStamp = { title: "Heavy suite passed", message: "tree tested" };
const codeShapeStamp = { title: "Code shape passed", message: "tree tested" };

type Scope = Record<string, string>;

async function scope(
  eventName: "pull_request" | "merge_group",
  notes: { title: string; message: string }[] = [],
  { conclusion = "success", labels = [], headRef = "fredcarle/feat/a-change" } = {},
): Promise<Scope> {
  const outputs: Scope = {};
  await runScope(
    {
      eventName,
      sha: "commit",
      payload: {
        pull_request: { labels: labels.map((name) => ({ name })), head: { ref: headRef } },
        merge_group: { head_ref: "refs/heads/gh-readonly-queue/main/pr-1-abc" },
      },
    },
    {
      rest: {
        git: { getCommit: async () => ({ data: { tree: { sha: "tested" } } }) },
        pulls: { get: async () => ({ data: { head: { sha: "head" } } }) },
        actions: {
          listWorkflowRuns: async () => ({ data: { workflow_runs: [{ id: 2 }] } }),
          listJobsForWorkflowRun: async () => [{ name: "Merge gate", id: 3, conclusion }],
        },
        checks: { listAnnotations: async () => notes },
      },
      paginate: (list: () => unknown) => list(),
    },
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
  );
  return outputs;
}

// The results Merge gate reads, as a run of the scope's decisions leaves them:
// a job the scope asks for succeeded, and one it does not ask for was skipped.
function gateEnv(outputs: Scope): Record<string, string> {
  const single = outputs.single === "true";
  const fast = outputs.fast === "true";
  const full = outputs.full === "true";
  const run = JSON.parse(outputs.run ?? "{}");
  const fastJob = fast ? "success" : "skipped";
  const fullJob = full ? "success" : "skipped";
  const labelled = (name: string) => (run[name] ? "success" : "skipped");
  return {
    ...process.env,
    CI_SCOPE: "success",
    CODE_SHAPE: outputs.code_shape === "true" ? "success" : "skipped",
    FORMAT: single || fast ? "success" : "skipped",
    LINT_DEFAULT: fastJob,
    FEATURE_CHECKS: labelled("feature_checks"),
    DEPENDENCY_CHECKS: fastJob,
    DOCS: fastJob,
    C_API: "success",
    OPENAPI_SNAPSHOT: fastJob,
    LINT: fastJob,
    UNIT_TESTS: fullJob,
    GO_DEFRADB: fullJob,
    BUILD_BINARIES: fullJob,
    WIZARD: fullJob,
    BUILD: fullJob,
    FEATURE_TESTS: labelled("feature_tests"),
    WASM: labelled("wasm"),
    CAR_FORMAT: labelled("car_format"),
    LEAN: labelled("lean"),
    CONFORMANCE: labelled("conformance"),
    INTEGRATION: labelled("integration"),
    TESTO_ARCHIVE: fullJob,
    TESTO: fullJob,
    TESTO_SUMMARY: fullJob,
    ...Object.fromEntries(Object.entries(run).map(([name, value]) => [`RUN_${name.toUpperCase()}`, String(value)])),
    SINGLE: outputs.single,
    FULL: outputs.full,
    FAST: outputs.fast,
    HEAVY: outputs.heavy,
    TREE: outputs.tree,
    RUN_TESTO: outputs.full,
    RUN_CODE_SHAPE: outputs.code_shape,
    RUN_FORMAT: String(single || fast),
    CHANGES_REQUESTED: "",
    COMMIT_PROBLEMS: "",
  };
}

function gateRun(outputs: Scope, overrides: Record<string, string> = {}) {
  return Bun.spawnSync(["bash", "-c", check.run], { env: { ...gateEnv(outputs), ...overrides } });
}

test("a single pull request runs only the checks that compile nothing", async () => {
  const outputs = await scope("pull_request");
  expect(outputs.single).toBe("true");
  for (const name of ["fast", "code_shape", "full", "heavy"]) expect(outputs[name]).toBe("false");
  const run = gateRun(outputs);
  expect(run.exitCode).toBe(0);
  expect(run.stdout.toString()).toContain("::notice title=Single pull request::");
  expect(run.stdout.toString()).not.toContain("passed::tree");
});

test("a check that ran on a single pull request still fails the merge", async () => {
  const outputs = await scope("pull_request");
  for (const [job, name] of [["C_API", "C API compatibility"], ["FORMAT", "Format and scripts"], ["CI_SCOPE", "CI scope"]]) {
    const run = gateRun(outputs, { [job]: "failure" });
    expect(run.exitCode).toBe(1);
    expect(run.stdout.toString()).toContain(`::error::${name} was failure`);
  }
  // A cancelled or skipped required job is no pass either.
  expect(gateRun(outputs, { FORMAT: "skipped" }).exitCode).toBe(1);
  expect(gateRun(outputs, { CI_SCOPE: "cancelled" }).exitCode).toBe(1);
});

test("a batch branch and any ci: label run the suite, as before", async () => {
  for (const options of [
    { headRef: "fredcarle/chore/batch-20261214-1", labels: ["ci:full"] },
    { labels: ["ci:full"] },
    { labels: ["ci:testo-go-http"] },
    { labels: ["ci:macos"] },
  ]) {
    const outputs = await scope("pull_request", [], options);
    expect(outputs.single).toBe("false");
    expect(outputs.full).toBe("true");
    expect(outputs.fast).toBe("true");
    expect(outputs.code_shape).toBe("true");
    expect(gateRun(outputs).exitCode).toBe(0);
  }
  // cache:kache only picks the compiler cache, so it stays a single pull request.
  const kache = await scope("pull_request", [], { labels: ["cache:kache"] });
  expect(kache.single).toBe("true");
  expect(kache.compiler_cache).toBe("kache");
  expect((await scope("pull_request")).compiler_cache).toBe("sccache");
});

test("ci:full asks for everything and ci:<job> for one job", async () => {
  const full = await scope("pull_request", [], { labels: ["ci:full"] });
  expect(full.heavy).toBe("true");
  const labelled = JSON.parse(full.run);
  for (const job of ["feature_checks", "feature_tests", "wasm", "car_format", "lean", "conformance", "integration"]) {
    expect(labelled[job]).toBe(true);
  }
  expect(full.testo_clients).toBe("in-process,in-process-secondary-index,rust-http,go-http,cli,legacy");

  const wasm = await scope("pull_request", [], { labels: ["ci:wasm"] });
  expect(wasm.heavy).toBe("false");
  const one = JSON.parse(wasm.run);
  expect(one.wasm).toBe(true);
  for (const job of ["feature_checks", "feature_tests", "car_format", "lean", "conformance", "integration"]) {
    expect(one[job]).toBe(false);
  }
  // The tree jobs of a labelled pull request still run its testo lanes.
  expect(wasm.testo_clients).toBe("in-process,in-process-secondary-index");
});

test("the nightly and a manual run still run the whole suite", async () => {
  for (const eventName of ["schedule", "workflow_dispatch"]) {
    const outputs = await scope(eventName as "pull_request");
    expect(outputs.single).toBe("false");
    expect(outputs.full).toBe("true");
    expect(outputs.fast).toBe("true");
    expect(outputs.code_shape).toBe("true");
    expect(outputs.heavy).toBe("true");
    expect(gateRun(outputs).exitCode).toBe(0);
  }
});

test("the queue runs the suite unless its tree already passed it", async () => {
  const plain = await scope("merge_group");
  expect(plain.single).toBe("false");
  expect(plain.full).toBe("true");
  expect(plain.code_shape).toBe("true");
  expect(plain.heavy).toBe("true");
  expect(gateRun(plain).exitCode).toBe(0);
  expect(gateRun(plain, { INTEGRATION: "failure" }).exitCode).toBe(1);

  // A heavy stamp without a code-shape one for this exact tree still owes code shape.
  for (const notes of [[heavyStamp], [heavyStamp, { ...codeShapeStamp, message: "tree different" }]]) {
    const outputs = await scope("merge_group", notes);
    expect(outputs.full).toBe("false");
    expect(outputs.code_shape).toBe("true");
    expect(gateRun(outputs, { CODE_SHAPE: "success" }).exitCode).toBe(0);
    expect(gateRun(outputs, { CODE_SHAPE: "skipped" }).exitCode).toBe(1);
  }
});

test("only a successful gate stamped for the exact tree permits a skip", async () => {
  const notes = [heavyStamp, codeShapeStamp];
  const failed = await scope("merge_group", notes, { conclusion: "failure" });
  expect(failed.code_shape).toBe("true");
  expect(failed.full).toBe("true");
  const reused = await scope("merge_group", notes);
  expect(reused.full).toBe("false");
  expect(reused.code_shape).toBe("false");
  expect(gateRun(reused, { CODE_SHAPE: "skipped" }).exitCode).toBe(0);
  expect(gateRun(reused, { CODE_SHAPE: "cancelled" }).exitCode).toBe(1);
  expect(gateRun(reused, { CODE_SHAPE: "failure" }).exitCode).toBe(1);
});

test("a successful ci:full pull request gate stamps the tree it checked", async () => {
  const outputs = await scope("pull_request", [], { labels: ["ci:full"] });
  const run = gateRun(outputs);
  expect(run.exitCode).toBe(0);
  expect(run.stdout.toString()).toContain("::notice title=Heavy suite passed::tree tested");
  expect(run.stdout.toString()).toContain("::notice title=Code shape passed::tree tested");
  const single = await scope("pull_request");
  expect(gateRun(single).stdout.toString()).not.toContain("passed::tree");
});
