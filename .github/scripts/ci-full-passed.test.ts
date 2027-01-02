import { expect, test } from "bun:test";
import { evaluate, runs } from "./gate-expr";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci-full-passed.yml").text());
const runScript = new Function("context", "github", "core", `return (async () => {
${jobs.drop.steps[0].with.script}
})();`);
const ci = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const check = ci.jobs["merge-gate"].steps.find((step) => step.name === "Check every queue job");

type Note = { title: string; message: string };
type Pull = { number: number; head: { sha: string }; labels: { name: string }[] };

const stamp: Note[] = [{ title: "Heavy suite passed", message: "tree t" }];
const pull = (number: number, labels = ["ci:full"], sha = "head"): Pull => ({ number, head: { sha }, labels: labels.map((name) => ({ name })) });

type Options = {
  pulls?: Pull[];
  notes?: Note[];
  gate?: string;
  newest?: number;
  // A run newer than every other, of the same commit on another branch.
  elsewhere?: number;
  headRepository?: { owner: { login: string } } | null;
  removeError?: { status: number };
};

async function run(options: Options = {}) {
  const { pulls = [pull(42)], notes = stamp, gate = "success", newest = 1, elsewhere, headRepository = { owner: { login: "contributor" } }, removeError } = options;
  // The runs of the commit, newest first.
  const ciRuns = [...(elsewhere ? [{ id: elsewhere, head_branch: "other" }] : []), { id: newest, head_branch: "feat" }];
  const removed: { issue_number: number; name: string }[] = [];
  let jobListings = 0;
  // Each read answers only for the run under test, so a script asking about
  // another head, workflow or job finds nothing.
  await runScript(
    {
      repo: { owner: "sourcenetwork", repo: "defradb.rs" },
      payload: { workflow_run: { id: 1, head_sha: "head", head_branch: "feat", head_repository: headRepository } },
    },
    {
      rest: {
        pulls: {
          list: async ({ head, state }: { head: string; state: string }) => ({ data: head === "contributor:feat" && state === "open" ? pulls : [] }),
        },
        actions: {
          listWorkflowRuns: async ({ workflow_id, head_sha, event, branch }: Record<string, string>) => ({
            data: {
              workflow_runs: workflow_id === "ci.yml" && head_sha === "head" && event === "pull_request"
                ? ciRuns.filter((r) => !branch || r.head_branch === branch)
                : [],
            },
          }),
          listJobsForWorkflowRun: async ({ run_id, filter }: { run_id: number; filter: string }) => {
            jobListings++;
            return { data: run_id === 1 && filter === "latest" ? [{ id: 3, name: "Merge gate", conclusion: gate }] : [] };
          },
        },
        checks: { listAnnotations: async ({ check_run_id }: { check_run_id: number }) => ({ data: check_run_id === 3 ? notes : [] }) },
        issues: {
          removeLabel: async ({ issue_number, name }: { issue_number: number; name: string }) => {
            if (removeError) throw removeError;
            removed.push({ issue_number, name });
          },
        },
      },
      paginate: async (list: (args: unknown) => Promise<{ data: unknown }>, args: unknown) => (await list(args)).data,
    },
    { info: () => {} },
  );
  return { removed, jobListings };
}

test("only a successful pull request run is read", () => {
  for (const event of ["pull_request", "merge_group", "schedule", "workflow_dispatch"]) {
    for (const conclusion of ["success", "failure", "cancelled", "skipped", "action_required"]) {
      const context = { github: { event: { workflow_run: { event, conclusion } } } };
      expect([event, conclusion, runs(jobs.drop.if, context)]).toEqual([event, conclusion, event === "pull_request" && conclusion === "success"]);
    }
  }
});

test("a passed suite takes ci:full off, and only ci:full", async () => {
  const { removed } = await run({ pulls: [pull(42, ["ci:integration", "ci:full", "ci:macos"])] });
  expect(removed).toEqual([{ issue_number: 42, name: "ci:full" }]);
});

// The notices ci.yml's Merge gate leaves with every job passed, but for `env`.
function mergeGate(env: Record<string, string>): Note[] {
  const passed = Object.fromEntries(Object.keys(check.env).map((name) => [name, "success"]));
  const result = Bun.spawnSync(["bash", "-c", check.run], {
    env: { ...process.env, ...passed, SINGLE: "false", HEAVY: "true", RUN_TESTO: "true", TREE: "t", MIRROR: "", CHANGES_REQUESTED: "", ...env },
  });
  return [...result.stdout.toString().matchAll(/::notice title=([^:]+)::(.+)/g)].map(([, title, message]) => ({ title, message }));
}

test("the notices of ci.yml's Merge gate decide", async () => {
  expect((await run({ notes: mergeGate({}) })).removed).toHaveLength(1);
  for (const env of [
    // No ci:full when the run started, or a middle stack member.
    { HEAVY: "false" },
    { TESTO: "failure" },
    { TESTO: "cancelled" },
    { BUILD: "skipped" },
    { CHANGES_REQUESTED: "reviewer" },
    // A prototype build names no tree for the queue to reuse.
    { TREE: "" },
  ]) {
    expect([env, (await run({ notes: mergeGate(env) })).removed]).toEqual([env, []]);
  }
});

test("a Merge gate that did not pass keeps the label", async () => {
  expect((await run({ gate: "failure" })).removed).toEqual([]);
});

test("a push since the run keeps the label for the newer run", async () => {
  expect((await run({ pulls: [pull(42, ["ci:full"], "newer")] })).removed).toEqual([]);
});

test("a newer run of the same head decides instead", async () => {
  expect((await run({ newest: 2 })).removed).toEqual([]);
});

test("a newer run of the commit on another branch decides nothing here", async () => {
  expect((await run({ elsewhere: 2 })).removed).toHaveLength(1);
});

test("a run with no ci:full pull request on its head lists no jobs", async () => {
  expect(await run({ pulls: [pull(42, ["ci:integration"])] })).toEqual({ removed: [], jobListings: 0 });
  expect(await run({ headRepository: null })).toEqual({ removed: [], jobListings: 0 });
});

test("the label comes off the pull request that carries it", async () => {
  const { removed } = await run({ pulls: [pull(7, []), pull(8)] });
  expect(removed).toEqual([{ issue_number: 8, name: "ci:full" }]);
});

test("a head two ci:full pull requests share keeps both labels", async () => {
  expect(await run({ pulls: [pull(7), pull(8)] })).toEqual({ removed: [], jobListings: 0 });
});

test("a label already taken off is not an error, any other failure is", async () => {
  await run({ removeError: { status: 404 } });
  await expect(run({ removeError: { status: 403 } })).rejects.toEqual({ status: 403 });
});

test("a later label neither cancels nor repeats the macOS tests", async () => {
  const macos = Bun.YAML.parse(await Bun.file(".github/workflows/ci-macos.yml").text());
  // The group a pull request event lands in, and whether it asks for the tests.
  const event = (action: string, label?: string) => {
    const context = {
      github: {
        workflow: "CI (macOS)",
        event_name: "pull_request",
        ref: "refs/pull/1/merge",
        event: { action, label: { name: label ?? null }, pull_request: { stack: null, base: { ref: "main" }, labels: [{ name: "ci:macos" }] } },
      },
    };
    return {
      group: macos.concurrency.group.replace(/\$\{\{.*?\}\}/g, (expression: string) => String(evaluate(expression, context))),
      runs: runs(macos.jobs.approval.if, context),
    };
  };
  const push = event("synchronize");
  expect(push.runs).toBe(true);
  for (const label of ["ci:full", "ci:macos"]) expect(event("labeled", label)).toEqual(push);
  const other = event("labeled", "bug");
  expect(other.runs).toBe(false);
  expect(other.group).not.toBe(push.group);
});
