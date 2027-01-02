import { expect, test } from "bun:test";
import { type Context, evaluate, runs } from "./gate-expr.ts";

const { jobs, concurrency } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const decide = jobs["ci-scope"].steps.find((step) => step.id === "decide");
const gate = jobs["merge-gate"];
const check = gate.steps.find((step) => step.name === "Check every queue job");
// setTimeout and Date are parameters so a test's waits take no time: each wait
// moves a fake clock forward instead.
const runScope = new Function("context", "github", "core", "setTimeout", `return (async () => {
${decide.with.script}
})();`);
const runMirror = new Function("context", "github", "core", "setTimeout", "Date", `return (async () => {
${gate.steps.find((step) => step.id === "mirror").with.script}
})();`);

const heavyStamp = { title: "Heavy suite passed", message: "tree tested" };
const codeShapeStamp = { title: "Code shape passed", message: "tree tested" };

type Scope = Record<string, string>;
// One pull request of a stack, bottom first: queued in the merge queue at
// position `at` (by default right behind the entry below it), and built when
// the queue has made its merge-group commit: from the start, from the given
// read of the stack on, or never.
type StackEntry = { number: number; queued: boolean; built: boolean | number; at?: number };

async function scope(
  eventName: "pull_request" | "merge_group",
  notes: { title: string; message: string }[] = [],
  { conclusion = "success", labels = [] as string[], stack = null as StackEntry[] | null, jobs = [] as Record<string, string>[], prStack = undefined as { number: number; position: number; size: number } | undefined, base = "main" } = {},
): Promise<Scope & { reads: number }> {
  const outputs: Scope = {};
  let reads = 0;
  await runScope(
    {
      eventName,
      sha: "commit",
      repo: { owner: "o", repo: "r" },
      payload: {
        pull_request: { labels: labels.map((name) => ({ name })), stack: prStack, base: { ref: base } },
        merge_group: { head_ref: "refs/heads/gh-readonly-queue/main/pr-1-abc" },
      },
    },
    {
      graphql: async () => {
        const read = reads++;
        return {
          repository: {
            pullRequest: {
              stack: stack && {
                entries: {
                  nodes: stack.map((e, i) => ({
                    position: i + 1,
                    pullRequest: {
                      number: e.number,
                      isInMergeQueue: e.queued,
                      mergeQueueEntry: e.queued
                        ? { position: e.at ?? i + 1, headCommit: e.built === true || (typeof e.built === "number" && read >= e.built) ? { oid: `merge-group-${e.number}` } : null }
                        : null,
                    },
                  })),
                },
              },
            },
          },
        };
      },
      rest: {
        git: { getCommit: async () => ({ data: { tree: { sha: "tested" } } }) },
        pulls: { get: async () => ({ data: { head: { sha: "head" } } }) },
        actions: {
          listWorkflowRuns: async () => ({ data: { workflow_runs: [{ id: 2 }] } }),
          // The CI scope jobs ran in an earlier attempt, so only filter 'all' lists them.
          listJobsForWorkflowRun: async ({ filter }: { filter: string }) =>
            [{ name: "Merge gate", id: 3, conclusion }, ...(filter === "all" ? jobs : [])],
        },
        checks: { listAnnotations: async () => notes },
      },
      paginate: (list: (params: unknown) => unknown, params: unknown) => list(params),
    },
    { info: () => {}, setOutput: (name: string, value: string) => { outputs[name] = value; } },
    (resolve: () => void) => resolve(),
  );
  return { ...outputs, reads };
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
  const asked = (name: string) => (outputs[name] === "true" ? "success" : "skipped");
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
    UNIT_TESTS: labelled("unit_tests"),
    GO_DEFRADB: asked("go"),
    GO_CONVERT: labelled("go_convert"),
    BUILD_BINARIES: asked("binaries"),
    WIZARD: fullJob,
    BUILD: fullJob,
    FEATURE_TESTS: labelled("feature_tests"),
    WASM: labelled("wasm"),
    CAR_FORMAT: labelled("car_format"),
    LEAN: labelled("lean"),
    CONFORMANCE: labelled("conformance"),
    INTEGRATION: labelled("integration"),
    TESTO_ARCHIVE: asked("testo"),
    TESTO: asked("testo"),
    TESTO_SUMMARY: asked("testo"),
    RUN_GO_CONVERT: String(Boolean(run.go_convert)),
    ...Object.fromEntries(Object.entries(run).map(([name, value]) => [`RUN_${name.toUpperCase()}`, String(value)])),
    SINGLE: outputs.single,
    FULL: outputs.full,
    FAST: outputs.fast,
    HEAVY: outputs.heavy,
    TREE: outputs.tree,
    RUN_TESTO: outputs.testo,
    RUN_GO: outputs.go,
    RUN_BINARIES: outputs.binaries,
    RUN_CODE_SHAPE: outputs.code_shape,
    RUN_FORMAT: String(single || fast),
    CHANGES_REQUESTED: "",
    MIRROR: outputs.mirror ?? "",
    MIRRORED: outputs.mirror ? "success" : "skipped",
  };
}

function gateRun(outputs: Scope, overrides: Record<string, string> = {}) {
  return Bun.spawnSync(["bash", "-c", check.run], { env: { ...gateEnv(outputs), ...overrides } });
}

test("a single pull request runs the cheap checks and none of the suite", async () => {
  const outputs = await scope("pull_request");
  expect(outputs.single).toBe("true");
  for (const name of ["fast", "code_shape", "full", "heavy"]) expect(outputs[name]).toBe("false");
  const run = JSON.parse(outputs.run);
  expect(run.car_format).toBe(true);
  for (const name of ["unit_tests", "feature_checks", "feature_tests", "wasm", "lean", "conformance", "integration", "go_convert"]) {
    expect(run[name]).toBe(false);
  }
  const gate = gateRun(outputs);
  expect(gate.exitCode).toBe(0);
  expect(gate.stdout.toString()).toContain("::notice title=Single pull request::");
  expect(gate.stdout.toString()).not.toContain("passed::tree");
});

test("a check that ran on a single pull request still fails the merge", async () => {
  const outputs = await scope("pull_request");
  for (const [job, name] of [
    ["C_API", "C API compatibility"],
    ["FORMAT", "Format and scripts"],
    ["CAR_FORMAT", "CAR format check"],
    ["CI_SCOPE", "CI scope"],
  ]) {
    const run = gateRun(outputs, { [job]: "failure" });
    expect(run.exitCode).toBe(1);
    expect(run.stdout.toString()).toContain(`::error::${name} was failure`);
  }
  // A cancelled or skipped required job is no pass either.
  expect(gateRun(outputs, { FORMAT: "skipped" }).exitCode).toBe(1);
  expect(gateRun(outputs, { CAR_FORMAT: "skipped" }).exitCode).toBe(1);
  expect(gateRun(outputs, { CI_SCOPE: "cancelled" }).exitCode).toBe(1);
});

test("ci:fast runs the fast checks on a single pull request", async () => {
  const outputs = await scope("pull_request", [], { labels: ["ci:fast"] });
  expect(outputs.single).toBe("true");
  expect(outputs.fast).toBe("true");
  for (const name of ["code_shape", "full", "heavy"]) expect(outputs[name]).toBe("false");
  const run = JSON.parse(outputs.run);
  expect(run.car_format).toBe(true);
  for (const name of ["unit_tests", "feature_checks", "feature_tests", "wasm", "lean", "conformance", "integration", "go_convert"]) {
    expect(run[name]).toBe(false);
  }
  const gate = gateRun(outputs);
  expect(gate.exitCode).toBe(0);
  expect(gate.stdout.toString()).not.toContain("passed::tree");
  // Every fast check is required, and skipped is no pass either.
  for (const [job, name] of [
    ["LINT_DEFAULT", "Lint (default)"],
    ["DEPENDENCY_CHECKS", "Dependency checks"],
    ["DOCS", "Docs"],
    ["OPENAPI_SNAPSHOT", "OpenAPI snapshot"],
    ["LINT", "Lint"],
  ]) {
    const failed = gateRun(outputs, { [job]: "failure" });
    expect(failed.exitCode).toBe(1);
    expect(failed.stdout.toString()).toContain(`::error::${name} was failure`);
    expect(gateRun(outputs, { [job]: "skipped" }).exitCode).toBe(1);
  }
});

test("ci:full runs the suite on the pull request", async () => {
  for (const options of [
    { labels: ["ci:full"] },
  ]) {
    const outputs = await scope("pull_request", [], options);
    expect(outputs.single).toBe("false");
    expect(outputs.full).toBe("true");
    expect(outputs.fast).toBe("true");
    expect(outputs.code_shape).toBe("true");
    expect(outputs.testo).toBe("true");
    expect(gateRun(outputs).exitCode).toBe(0);
  }
  // cache:kache only picks the compiler cache, so it stays a single pull request.
  const kache = await scope("pull_request", [], { labels: ["cache:kache"] });
  expect(kache.single).toBe("true");
  expect(kache.compiler_cache).toBe("kache");
  expect((await scope("pull_request")).compiler_cache).toBe("sccache");
});

test("a middle stack member runs no suite, whatever its labels", async () => {
  // A bot's push and a queue-failure label reach the scope as the same payload:
  // the labels stay on the pull request, and its stack position decides. Its base
  // is the branch below it, so it is tested by the top's run, not its own.
  for (const position of [1, 2]) {
    for (const labels of [["ci:full"], ["ci:lean"], ["ci:fast"], ["ci:feature-tests", "ci:macos"], []]) {
      const outputs = await scope("pull_request", [], { labels, prStack: { number: 9, position, size: 3 }, base: "release/1.0" });
      expect(outputs.single).toBe("true");
      for (const name of ["fast", "code_shape", "full", "heavy"]) expect(outputs[name]).toBe("false");
      expect(Object.entries(JSON.parse(outputs.run)).every(([name, wanted]) => wanted === (name === "car_format"))).toBe(true);
      const run = gateRun(outputs);
      expect(run.exitCode).toBe(0);
      expect(run.stdout.toString()).toContain("::notice title=Single pull request::");
    }
  }
});

test("the bottom of a stack with ci:full runs the suite and stamps its tree for reuse", async () => {
  const bottom = await scope("pull_request", [], { labels: ["ci:full"], prStack: { number: 9, position: 1, size: 3 } });
  expect(bottom.single).toBe("false");
  expect(bottom.full).toBe("true");
  expect(bottom.fast).toBe("true");
  expect(bottom.code_shape).toBe("true");
  expect(bottom.heavy).toBe("true");
  expect(bottom.testo).toBe("true");
  const run = gateRun(bottom);
  expect(run.exitCode).toBe(0);
  // Its PR run tests its head merged with main: the queue builds the same tree
  // when it is queued alone, so the passed tree is reusable there.
  const stamped = run.stdout.toString();
  expect(stamped).toContain("::notice title=Heavy suite passed::tree tested");
  expect(stamped).toContain("::notice title=Code shape passed::tree tested");
  const notices = [...stamped.matchAll(/::notice title=([^:]+)::(.+)/g)].map(([, title, message]) => ({ title, message }));
  // Queued alone: the stack's bottom is entry #1, with its upper entries not queued.
  const queue = await scope("merge_group", notices, {
    stack: [{ number: 1, queued: true, built: true }, { number: 2, queued: false, built: false }, { number: 3, queued: false, built: false }],
  });
  expect(queue.mirror).toBe("");
  expect(queue.full).toBe("false");
  expect(queue.code_shape).toBe("false");
  expect(gateRun(queue).exitCode).toBe(0);
  // Without the label the bottom stays lean.
  const lean = await scope("pull_request", [], { prStack: { number: 9, position: 1, size: 3 } });
  expect(lean.single).toBe("true");
  for (const name of ["fast", "code_shape", "full", "heavy"]) expect(lean[name]).toBe("false");
  expect(gateRun(lean).exitCode).toBe(0);
  expect(gateRun(lean).stdout.toString()).toContain("::notice title=Single pull request::");
});

test("the top of a stack runs its labelled suite", async () => {
  const top = await scope("pull_request", [], { labels: ["ci:full"], prStack: { number: 9, position: 3, size: 3 }, base: "fredcarle/feat/below" });
  expect(top.single).toBe("false");
  expect(top.full).toBe("true");
  expect(top.heavy).toBe("true");
  expect(gateRun(top).exitCode).toBe(0);
  // Unlabelled, the top is a single pull request like any other.
  expect((await scope("pull_request", [], { prStack: { number: 9, position: 3, size: 3 }, base: "fredcarle/feat/below" })).single).toBe("true");
  // On the top of a stack, ci:fast turns on the fast checks alone.
  const fast = await scope("pull_request", [], { labels: ["ci:fast"], prStack: { number: 9, position: 3, size: 3 }, base: "fredcarle/feat/below" });
  expect(fast.single).toBe("true");
  expect(fast.fast).toBe("true");
  expect(fast.full).toBe("false");
  expect(fast.heavy).toBe("false");
  expect(gateRun(fast).exitCode).toBe(0);
});

test("ci:full asks for everything and ci:<job> for one job", async () => {
  const full = await scope("pull_request", [], { labels: ["ci:full"] });
  expect(full.heavy).toBe("true");
  const labelled = JSON.parse(full.run);
  for (const job of ["unit_tests", "feature_checks", "feature_tests", "wasm", "car_format", "lean", "conformance", "integration"]) {
    expect(labelled[job]).toBe(true);
  }
  expect(full.testo_clients).toBe("in-process,in-process-secondary-index,rust-http,go-http,cli,legacy");

  const wasm = await scope("pull_request", [], { labels: ["ci:wasm"] });
  expect(wasm.heavy).toBe("false");
  const one = JSON.parse(wasm.run);
  expect(one.wasm).toBe(true);
  // The cheap CAR check runs for every pull request.
  expect(one.car_format).toBe(true);
  for (const job of ["unit_tests", "feature_checks", "feature_tests", "lean", "conformance", "integration", "go_convert"]) {
    expect(one[job]).toBe(false);
  }
  // A narrow label runs no tree jobs: no in-process testo, no binaries.
  expect(wasm.testo).toBe("false");
  expect(wasm.binaries).toBe("false");
});

test("a ci:<job> label runs that job alone, with only the builds it needs", async () => {
  const cases: [string, string, Record<string, string>][] = [
    ["ci:unit-test", "UNIT_TESTS", { testo: "false", go: "false", binaries: "false" }],
    ["ci:wasm", "WASM", { testo: "false", go: "false", binaries: "false" }],
    ["ci:lean", "LEAN", { testo: "false", go: "false", binaries: "false" }],
    ["ci:conformance", "CONFORMANCE", { testo: "false", go: "false", binaries: "true" }],
    ["ci:io-variants", "CONFORMANCE", { testo: "false", go: "false", binaries: "true" }],
    ["ci:integration", "INTEGRATION", { testo: "false", go: "true", binaries: "true" }],
    ["ci:testo-go-http", "TESTO", { testo: "true", go: "true", binaries: "true" }],
  ];
  for (const [label, job, builds] of cases) {
    const outputs = await scope("pull_request", [], { labels: [label] });
    // Still a single pull request: no fast checks, suite, benchmark or native consumer.
    expect(outputs.single).toBe("true");
    for (const name of ["fast", "code_shape", "full", "heavy"]) expect(outputs[name]).toBe("false");
    for (const [name, value] of Object.entries(builds)) expect(outputs[name]).toBe(value);
    const run = gateRun(outputs);
    expect(run.exitCode).toBe(0);
    // The labelled job is required: skipping or failing it fails the merge.
    expect(gateRun(outputs, { [job]: "skipped" }).exitCode).toBe(1);
    expect(gateRun(outputs, { [job]: "failure" }).exitCode).toBe(1);
    // So are the builds it needs.
    const needed = { go: ["GO_DEFRADB"], binaries: ["BUILD_BINARIES"], testo: ["TESTO_ARCHIVE", "TESTO_SUMMARY"] };
    for (const [build, names] of Object.entries(needed)) {
      if (builds[build] !== "true") continue;
      for (const name of names) expect(gateRun(outputs, { [name]: "skipped" }).exitCode).toBe(1);
    }
  }
  // ci:io-variants alone runs the two io-variant lanes, not the default one.
  const io = await scope("pull_request", [], { labels: ["ci:io-variants"] });
  expect(JSON.parse(io.io_variants).map((v: { suffix: string }) => v.suffix)).toEqual(["-epoll", "-no-recv-buffers"]);
  const both = await scope("pull_request", [], { labels: ["ci:io-variants", "ci:conformance"] });
  expect(JSON.parse(both.io_variants)).toHaveLength(3);
  // A labelled testo client runs alone, without the in-process lanes.
  const goHttp = await scope("pull_request", [], { labels: ["ci:testo-go-http"] });
  expect(goHttp.testo_clients).toBe("go-http");
  expect(JSON.parse(goHttp.testo_matrix).include.map((l: { client: string }) => l.client)).toEqual(["go-http"]);
  // ci:macos and cache:kache start nothing in this workflow.
  for (const label of ["ci:macos", "cache:kache"]) {
    const outputs = await scope("pull_request", [], { labels: [label] });
    expect(outputs.single).toBe("true");
    for (const name of ["full", "testo", "go", "binaries"]) expect(outputs[name]).toBe("false");
  }
});

test("ci:rustc-threads is read from the pull request's labels only, and starts nothing", async () => {
  const labelled = await scope("pull_request", [], { labels: ["ci:rustc-threads"] });
  expect(labelled.rustc_threads).toBe("true");
  expect(labelled.single).toBe("true");
  for (const name of ["full", "testo", "go", "binaries"]) expect(labelled[name]).toBe("false");
  expect(labelled.peak_mem).toBe("true");
  const plain = await scope("pull_request", [], { labels: ["ci:full"] });
  expect(plain.rustc_threads).toBe("false");
  expect(plain.peak_mem).toBe("false");
  // The queue and the nightly read no labels.
  const queue = await scope("merge_group");
  expect(queue.rustc_threads).toBe("false");
  expect(queue.peak_mem).toBe("false");
});

test("ci:peak-mem prints peak memory without the rustc flags, and starts nothing", async () => {
  const baseline = await scope("pull_request", [], { labels: ["ci:peak-mem"] });
  expect(baseline.peak_mem).toBe("true");
  expect(baseline.rustc_threads).toBe("false");
  expect(baseline.single).toBe("true");
  for (const name of ["full", "testo", "go", "binaries"]) expect(baseline[name]).toBe("false");
});

test("every run builds with the next solver, the merge queue's and a middle stack member's included", async () => {
  const runs = [
    await scope("pull_request", []),
    await scope("pull_request", [], { labels: ["ci:full"] }),
    await scope("pull_request", [], { labels: ["ci:full"], prStack: { number: 9, position: 2, size: 3 }, base: "release/1.0" }),
    ...(await Promise.all(["merge_group", "schedule", "workflow_dispatch"].map((eventName) => scope(eventName as "merge_group")))),
  ];
  for (const outputs of runs) expect(outputs.next_solver).toBe("true");
});

test("ci:code-shape runs Code shape alone on a single pull request, and Merge gate accepts it", async () => {
  const outputs = await scope("pull_request", [], { labels: ["ci:code-shape"] });
  expect(outputs.single).toBe("true");
  expect(outputs.code_shape).toBe("true");
  // None of the suite starts: the label adds Code shape and nothing else.
  for (const name of ["fast", "full", "heavy", "testo", "go", "binaries"]) expect(outputs[name]).toBe("false");
  expect(Object.entries(JSON.parse(outputs.run)).every(([name, wanted]) => wanted === (name === "car_format"))).toBe(true);
  expect(gateRun(outputs).exitCode).toBe(0);
  // Code shape is run, so Merge gate refuses it skipped or failed.
  expect(gateRun(outputs, { CODE_SHAPE: "skipped" }).exitCode).toBe(1);
  expect(gateRun(outputs, { CODE_SHAPE: "failure" }).exitCode).toBe(1);
  // Without the label a single pull request still skips it.
  expect((await scope("pull_request")).code_shape).toBe("false");
  // The label changes nothing for the queue, and a middle stack member reads no labels.
  expect((await scope("merge_group")).code_shape).toBe("true");
  const middle = await scope("pull_request", [], { labels: ["ci:code-shape"], prStack: { number: 9, position: 1, size: 3 }, base: "release/1.0" });
  expect(middle.code_shape).toBe("false");
  // An entry that reuses its tree's code shape result still skips it.
  const reused = await scope("merge_group", [heavyStamp, codeShapeStamp]);
  expect(reused.code_shape).toBe("false");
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

// What `approval` reads of each event. Only a pull request has a payload pull
// request; path-labels is skipped elsewhere, so its outputs are empty there.
function event(name: string, { labels = [] as string[], stack = null as { position: number; size: number } | null, base = "main" } = {}) {
  const pr = name === "pull_request";
  return {
    github: {
      event_name: name,
      repository: "o/r",
      event: pr ? { pull_request: { stack, base: { ref: base }, labels: labels.map((label) => ({ name: label })), head: { ref: "feat/a", repo: { full_name: "o/r" } } } } : {},
    },
    needs: { "path-labels": { outputs: pr ? { status: "ok", has_labels: "false" } : {} } },
  };
}

test("a pull request that bills runners and a manual run wait for approval, the nightly and the queue do not", () => {
  const labels = ["ci:full"];
  const cases = {
    "single pull request": [event("pull_request"), false],
    "labelled pull request": [event("pull_request", { labels }), true],
    "labelled stack top": [event("pull_request", { labels, stack: { position: 3, size: 3 }, base: "feat/b" }), true],
    "labelled stack middle": [event("pull_request", { labels, stack: { position: 2, size: 3 }, base: "feat/b" }), false],
    "labelled stack bottom": [event("pull_request", { labels, stack: { position: 1, size: 3 } }), true],
    "manual run": [event("workflow_dispatch"), true],
    "nightly": [event("schedule"), false],
    "merge queue": [event("merge_group"), false],
  } as const;
  for (const [name, [context, waits]] of Object.entries(cases)) {
    expect([name, runs(jobs.approval.if, context)]).toEqual([name, waits]);
    expect(runs(jobs.approval.if, context, { cancelled: true })).toBe(false);
  }
  // Start waiting workflows re-runs pull request runs, which a manual run has none of.
  expect(runs(jobs["start-waiting"].if, event("workflow_dispatch"))).toBe(false);
});

// A run's concurrency group: each `${{ }}` of the expression evaluated.
const group = (github: Context["github"]) =>
  concurrency.group.replace(/\$\{\{(.*?)\}\}/g, (_: string, expression: string) => String(evaluate(expression, { github })));

test("on main a manual run waiting for approval does not hold the nightly", () => {
  const main = "refs/heads/main";
  const run = (event_name: string, ref: string, { head_ref = "", event = {} } = {}) =>
    ({ workflow: "CI", repository: "o/r", sha: "commit", event_name, ref, ref_name: ref.replace("refs/heads/", ""), head_ref, event });
  const nightly = run("schedule", main);
  const onMain = run("workflow_dispatch", main);
  expect(group(onMain)).not.toBe(group(nightly));
  // Off main the event is no part of the key: a push still cancels a manual run.
  const pull = run("pull_request", "refs/pull/1/merge", { head_ref: "feat/a", event: { pull_request: { number: 1, head: { repo: { full_name: "o/r" } } } } });
  const onBranch = run("workflow_dispatch", "refs/heads/feat/a");
  expect(group(onBranch)).toBe(group(pull));
  const cancels = [pull, onBranch, nightly, onMain].map((github) => runs(concurrency["cancel-in-progress"], { github }));
  expect(cancels).toEqual([true, true, false, false]);
  // Each queue entry keeps its own group.
  const queued = (entry: string) => group(run("merge_group", `refs/heads/gh-readonly-queue/main/${entry}`));
  expect(queued("pr-1-abc")).not.toBe(queued("pr-2-def"));
});

test("no paid job of a manual run starts before its approval, or after a refusal", async () => {
  const outputs = await scope("workflow_dispatch" as "pull_request");
  const context = (result: string) => ({ needs: { approval: { result }, "ci-scope": { outputs } } });
  const waitsForApproval = (id: string): boolean =>
    id === "approval" || [jobs[id].needs ?? []].flat().some(waitsForApproval);
  // Every RunsOn job, and every reusable workflow, whose jobs are RunsOn ones.
  const paid = Object.keys(jobs).filter((id) => jobs[id].uses || String(jobs[id]["runs-on"]).startsWith("runs-on="));
  expect(paid).toContain("unit-tests");
  expect(paid).toContain("testo");
  for (const id of ["ci-scope", ...paid]) expect([id, waitsForApproval(id)]).toEqual([id, true]);
  expect(runs(jobs["ci-scope"].if, context("success"))).toBe(true);
  expect(runs(jobs["ci-scope"].if, context("failure"), { failed: true })).toBe(false);
  for (const id of paid) {
    // A refused approval stops each job whatever the outputs would ask for.
    expect([id, runs(jobs[id].if, context("failure"), { failed: true })]).toEqual([id, false]);
    // Approved, the manual run is the whole suite; it uses no kache to share.
    expect([id, runs(jobs[id].if, context("success"))]).toEqual([id, id !== "kache-promote"]);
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
  expect(JSON.parse(reused.run).car_format).toBe(false);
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

// The notices a passing ci:full run with this label leaves on its Merge gate.
async function fullRunNotices(label: string) {
  const run = gateRun(await scope("pull_request", [], { labels: ["ci:full", label] }));
  expect(run.exitCode).toBe(0);
  return [...run.stdout.toString().matchAll(/::notice title=([^:]+)::(.+)/g)].map(([, title, message]) => ({ title, message }));
}

test("a ci:full run of a prototype build stamps no tree, so the queue runs the suite", async () => {
  for (const label of ["ci:rustc-threads", "ci:nextest-archive"]) {
    const notices = await fullRunNotices(label);
    expect([label, notices]).toEqual([label, []]);
    const queue = await scope("merge_group", notices);
    const { unit_tests } = JSON.parse(queue.run);
    expect([label, queue.heavy, queue.full, queue.code_shape, unit_tests]).toEqual([label, "true", "true", "true", true]);
  }
});

test("ci:peak-mem keeps the default build, so its ci:full run still stamps", async () => {
  const notices = await fullRunNotices("ci:peak-mem");
  expect(notices).toEqual([heavyStamp, codeShapeStamp]);
  const queue = await scope("merge_group", notices);
  expect([queue.heavy, queue.full, queue.code_shape]).toEqual(["false", "false", "false"]);
});

test("a stack entry below the highest built entry runs nothing and mirrors it", async () => {
  const stack = [1, 2, 3].map((number) => ({ number, queued: true, built: true }));
  const outputs = await scope("merge_group", [], { stack });
  expect(outputs.mirror).toBe("3");
  for (const name of ["full", "fast", "code_shape", "heavy"]) expect(outputs[name]).toBe("false");
  expect(JSON.parse(outputs.run).car_format).toBe(false);
  const run = gateRun(outputs);
  expect(run.exitCode).toBe(0);
  expect(run.stdout.toString()).not.toContain("passed::tree");
  // The suite's jobs are skipped, but the checks that still run must pass, and
  // the entry passes only on the mirrored result.
  expect(gateRun(outputs, { C_API: "failure" }).exitCode).toBe(1);
  for (const mirrored of ["skipped", "failure", "cancelled"]) {
    expect(gateRun(outputs, { MIRRORED: mirrored }).exitCode).toBe(1);
  }

  // The highest entry still contiguous with this one in the queue is mirrored:
  // a pull request queued between two stack entries cuts the stack there.
  const cut = await scope("merge_group", [], {
    stack: [{ number: 1, queued: true, built: true }, { number: 2, queued: true, built: true }, { number: 3, queued: true, built: true, at: 4 }],
  });
  expect(cut.mirror).toBe("2");

  // A stack entry whose upper entries are not queued, are queued apart from it,
  // or that is the top, runs the suite on its own merge-group commit.
  for (const stack of [
    [{ number: 1, queued: true, built: true }, { number: 2, queued: false, built: false }],
    [{ number: 1, queued: true, built: true }, { number: 2, queued: true, built: true, at: 3 }],
    [{ number: 2, queued: true, built: true }, { number: 1, queued: true, built: true }],
  ]) {
    const own = await scope("merge_group", [], { stack });
    expect(own.mirror).toBe("");
    expect(own.full).toBe("true");
    expect(own.heavy).toBe("true");
  }

  // An entry above that has no commit yet gets a minute (six more reads) to be
  // built; one built in time is mirrored, and one never built is passed over.
  const late = await scope("merge_group", [], {
    stack: [{ number: 1, queued: true, built: true }, { number: 2, queued: true, built: true }, { number: 3, queued: true, built: 2 }],
  });
  expect(late.mirror).toBe("3");
  expect(late.reads).toBe(3);
  const never = await scope("merge_group", [], {
    stack: [{ number: 1, queued: true, built: true }, { number: 2, queued: true, built: true }, { number: 3, queued: true, built: false }],
  });
  expect(never.mirror).toBe("2");
  expect(never.reads).toBe(7);
});

// One read of #3, the stack's top: its state, its queue entry's commit with the
// check suites on it, and where the stack sits in the queue. `holds` is whether
// that commit holds this entry's; `split` puts another pull request between #2
// and #3.
type Suite = { app?: string; path?: string; event?: string; status?: string; gates?: { id: number; conclusion: string }[] };
type Round = { merged?: boolean; ownMerged?: boolean; queued?: boolean; oid?: string; holds?: boolean; split?: boolean; suites?: Suite[] } | Error;

// Runs the mirror step for entry #1 against #3, reading `rounds` one per poll
// (the last repeats).
async function mirror(...rounds: Round[]) {
  const failed: string[] = [];
  const notices: string[] = [];
  let read = 0;
  let clock = 0;
  process.env.TOP = "3";
  try {
    await runMirror(
      {
        repo: { owner: "o", repo: "r" },
        sha: "entry-1",
        payload: { merge_group: { head_ref: "refs/heads/gh-readonly-queue/main/pr-1-abc" } },
      },
      {
        graphql: async () => {
          const r = rounds[Math.min(read++, rounds.length - 1)];
          // A read takes a second.
          clock += 1000;
          if (r instanceof Error) throw r;
          const queued = r.queued ?? !r.merged;
          return {
            repository: {
              own: {
                merged: r.ownMerged ?? false,
                stack: {
                  entries: {
                    nodes: [1, 2, 3].map((number) => ({
                      position: number,
                      pullRequest: { number, isInMergeQueue: true, mergeQueueEntry: { position: number === 3 && r.split ? 4 : number } },
                    })),
                  },
                },
              },
              top: {
                merged: r.merged ?? false,
                isInMergeQueue: queued,
                mergeQueueEntry: queued ? {
                  headCommit: {
                    oid: r.oid ?? "merge-group-3",
                    checkSuites: {
                      nodes: (r.suites ?? []).map((s) => ({
                        status: s.status ?? "COMPLETED",
                        app: { slug: s.app ?? "github-actions" },
                        workflowRun: { event: s.event ?? "merge_group", url: "run", file: { path: s.path ?? ".github/workflows/ci.yml" } },
                        checkRuns: { nodes: (s.gates ?? []).map((g) => ({ databaseId: g.id, conclusion: g.conclusion, detailsUrl: `job-${g.id}` })) },
                      })),
                    },
                  },
                } : null,
              },
            },
          };
        },
        rest: {
          repos: {
            compareCommitsWithBasehead: async ({ basehead }: { basehead: string }) => {
              const oid = basehead.split("...")[1];
              const r = rounds.find((r) => !(r instanceof Error) && (r.oid ?? "merge-group-3") === oid) as Exclude<Round, Error>;
              return { data: { status: r.holds === false ? "diverged" : "ahead" } };
            },
          },
        },
      },
      { notice: (m: string) => notices.push(m), setFailed: (m: string) => failed.push(m) },
      // A mirror that keeps waiting past its own deadline fails the test instead
      // of spinning.
      (resolve: () => void, ms: number) => {
        if (read > 100) throw new Error("the mirror kept waiting");
        clock += ms;
        resolve();
      },
      { now: () => clock },
    );
  } finally {
    delete process.env.TOP;
  }
  return { failed, notices, read, clock };
}

const passed = (id = 1): Suite => ({ gates: [{ id, conclusion: "SUCCESS" }] });

test("a mirroring entry passes only when the stack top's own Merge gate passed", async () => {
  expect((await mirror({ suites: [passed()] })).failed).toEqual([]);
  expect((await mirror({ merged: true, ownMerged: true })).failed).toEqual([]);

  const failure = await mirror({ suites: [{ gates: [{ id: 1, conclusion: "FAILURE" }] }] });
  expect(failure.failed.join()).toContain("#3's Merge gate was failure");
  // A Merge gate from another app or another workflow proves nothing.
  const spoofed = await mirror({
    suites: [
      { app: "other", ...passed(5) },
      { path: ".github/workflows/other.yml", ...passed(6) },
      { event: "pull_request", ...passed(7) },
      { gates: [{ id: 1, conclusion: "CANCELLED" }] },
    ],
  });
  expect(spoofed.failed.join()).toContain("#3's Merge gate was cancelled");
  // The top was ejected or dequeued: this entry must not merge without it.
  const left = await mirror({ queued: false });
  expect(left.failed.join()).toContain("left the merge queue without merging");
  // The top merged somewhere this entry did not go with it.
  const elsewhere = await mirror({ merged: true, ownMerged: false });
  expect(elsewhere.failed.join()).toContain("merged without this entry");
  // A pull request got between this entry and the top since it was queued.
  const split = await mirror({ split: true, suites: [passed()] });
  expect(split.failed.join()).toContain("no longer sits together");
});

test("a mirroring entry waits for a result that speaks for its own commit", async () => {
  // A top commit built before the queue rebuilt this entry holds an older one:
  // its green gate is waited out, and the rebuilt top's result decides.
  const stale = await mirror({ oid: "old", holds: false, suites: [passed()] }, { oid: "new", suites: [{ gates: [{ id: 1, conclusion: "FAILURE" }] }] });
  expect(stale.read).toBe(2);
  expect(stale.failed.join()).toContain("#3's Merge gate was failure on new");
  // A rerun reopens the top's suite: its earlier green gate counts only once the
  // rerun finished, and the newest gate decides.
  const rerun = await mirror({ suites: [{ status: "IN_PROGRESS", ...passed(1) }] }, { suites: [{ gates: [{ id: 1, conclusion: "SUCCESS" }, { id: 2, conclusion: "FAILURE" }] }] });
  expect(rerun.read).toBe(2);
  expect(rerun.failed.join()).toContain("#3's Merge gate was failure");
  // A failed read is retried; three in a row fail the entry.
  const blip = await mirror(new Error("502"), new Error("502"), { suites: [passed()] });
  expect(blip.failed).toEqual([]);
  const down = await mirror(new Error("502"), new Error("502"), new Error("502"), { suites: [passed()] });
  expect(down.failed.join()).toContain("failed 3 times in a row: 502");
  // A top that never finishes fails the entry before the queue's own timeout.
  const stuck = await mirror({ suites: [{ status: "IN_PROGRESS" }] });
  expect(stuck.failed.join()).toContain("did not finish within 44 minutes");
  expect(stuck.clock).toBe(44 * 60 * 1000);
});

test("a queue entry shares its pull request's kache from the first CI scope that ran on its head", async () => {
  const jobs = [
    { name: "Approve run", conclusion: "success", started_at: "2026-12-14T20:00:00Z" },
    { name: "CI scope", conclusion: "cancelled", started_at: "2026-12-14T20:30:00Z" },
    { name: "CI scope", conclusion: "success", started_at: "2026-12-14T22:00:00Z" },
    { name: "CI scope", conclusion: "success", started_at: "2026-12-14T21:40:00Z" },
  ];
  const outputs = await scope("merge_group", [], { jobs });
  expect(JSON.parse(outputs.kache_pr)).toEqual({ number: 1, since: "2026-12-14T21:40:00Z" });
  expect((await scope("merge_group")).kache_pr).toBeUndefined();
  expect((await scope("pull_request", [], { jobs })).kache_pr).toBeUndefined();
});
