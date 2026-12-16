import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/cancel-pr-ci.yml").text());
const step = jobs.cancel.steps.find((s: { uses?: string }) => (s.uses ?? "").startsWith("actions/github-script"));
const runCancel = new Function("context", "github", "core", `return (async () => {
${step.with.script}
})();`);

type Run = {
  id: number;
  name: string;
  path: string;
  event: string;
  status: string;
  head_branch: string;
  created_at: string;
  head_repository: { full_name: string } | null;
  head_sha: string;
};

type Pr = { number: number; base: { ref: string }; head: { ref: string; sha: string; repo: { full_name: string } | null } };

// This workflow's own run started at noon; the dequeue or close happened just before.
const started = "2026-12-16T12:00:00Z";

function api(runs: Run[], finished: number[], cancelled: number[], failWith?: number) {
  const matches = (run: Run, options: Record<string, unknown>) =>
    (!options.event || run.event === options.event) &&
    (!options.status || run.status === options.status) &&
    (!options.branch || run.head_branch === options.branch);
  return {
    rest: {
      actions: {
        getWorkflowRun: async () => ({ data: { created_at: started } }),
        listWorkflowRunsForRepo: async (options: Record<string, unknown>) => ({
          data: { workflow_runs: runs.filter((run) => matches(run, options)) },
        }),
        // The per-workflow list: the repository-wide one takes no workflow_id.
        listWorkflowRuns: async (options: Record<string, unknown>) => ({
          data: {
            workflow_runs: runs.filter((run) => run.path === `.github/workflows/${options.workflow_id}` && matches(run, options)),
          },
        }),
        cancelWorkflowRun: async ({ run_id }: { run_id: number }) => {
          if (failWith) {
            const error = new Error("Server Error") as Error & { status: number };
            error.status = failWith;
            throw error;
          }
          if (finished.includes(run_id)) {
            const error = new Error("Cannot cancel a workflow run that is completed") as Error & { status: number };
            error.status = 409;
            throw error;
          }
          cancelled.push(run_id);
        },
      },
    },
    paginate: async (list: (options: unknown) => Promise<{ data: { workflow_runs: unknown[] } }>, options: unknown) =>
      (await list(options)).data.workflow_runs,
  };
}

async function cancel(action: string, pr: Pr, runs: Run[], finished: number[] = []) {
  const cancelled: number[] = [];
  const logs: string[] = [];
  await runCancel(
    { eventName: "pull_request_target", payload: { action, pull_request: pr }, repo: { owner: "o", repo: "r" }, runId: 99 },
    api(runs, finished, cancelled),
    { info: (line: string) => logs.push(line) },
  );
  return { cancelled, logs };
}

function run(id: number, fields: Partial<Run>): Run {
  return {
    id,
    name: "CI",
    path: ".github/workflows/ci.yml",
    event: "merge_group",
    status: "in_progress",
    head_branch: "gh-readonly-queue/main/pr-42-abc123",
    created_at: "2026-12-16T11:30:00Z",
    head_repository: { full_name: "o/r" },
    head_sha: "head",
    ...fields,
  };
}

const pr = (base = "main", number = 42, repo: string | null = "o/r"): Pr => ({
  number,
  base: { ref: base },
  head: { ref: "fredcarle/feat/a-change", sha: "head", repo: repo ? { full_name: repo } : null },
});

test("dequeued cancels only the removed PR's unfinished merge-queue runs", async () => {
  const { cancelled, logs } = await cancel("dequeued", pr(), [
    run(1, {}),
    run(2, { status: "queued" }),
    run(3, { status: "waiting", head_branch: "gh-readonly-queue/main/pr-42-def456" }),
    run(4, { status: "requested" }),
    run(10, { status: "pending" }),
    run(5, { head_branch: "gh-readonly-queue/main/pr-420-abc" }),
    run(6, { head_branch: "gh-readonly-queue/main/pr-7-abc" }),
    run(7, { status: "completed" }),
    run(8, { event: "pull_request", head_branch: "gh-readonly-queue/main/pr-42-abc" }),
    run(9, { head_branch: "gh-readonly-queue/release/1.0/pr-42-abc" }),
  ]);
  expect(cancelled.sort((a, b) => a - b)).toEqual([1, 2, 3, 4, 10]);
  // One line per cancelled run.
  expect(logs.length).toBe(5);
});

test("dequeued leaves the run of a re-enqueue that came after it", async () => {
  const { cancelled } = await cancel("dequeued", pr(), [
    run(1, {}),
    run(2, { status: "queued", head_branch: "gh-readonly-queue/main/pr-42-fff000", created_at: "2026-12-16T12:00:05Z" }),
  ]);
  expect(cancelled).toEqual([1]);
});

test("dequeued follows the PR's base ref, not main", async () => {
  const { cancelled } = await cancel("dequeued", pr("release/1.0"), [
    run(1, { head_branch: "gh-readonly-queue/release/1.0/pr-42-abc" }),
    run(2, { head_branch: "gh-readonly-queue/main/pr-42-abc" }),
  ]);
  expect(cancelled).toEqual([1]);
});

test("closed cancels unfinished CI and perf runs of the PR's own head", async () => {
  const branch = "fredcarle/feat/a-change";
  const { cancelled, logs } = await cancel("closed", pr(), [
    run(11, { event: "pull_request", head_branch: branch }),
    run(12, { event: "pull_request", status: "queued", head_branch: branch }),
    run(13, { name: "Performance (pull request)", path: ".github/workflows/perf-pr.yml", event: "pull_request", head_branch: branch }),
    run(14, { name: "Code shape", path: ".github/workflows/lint.yml", event: "pull_request", head_branch: branch }),
    run(15, { event: "pull_request", head_branch: "fredcarle/feat/other" }),
    run(16, { event: "pull_request", status: "completed", head_branch: branch }),
    // A same-named branch's nightly, or a fork's same-named branch, is someone else's.
    run(17, { event: "schedule", head_branch: branch }),
    run(18, { event: "pull_request", head_branch: branch, head_repository: { full_name: "someone/fork" } }),
  ]);
  expect(cancelled.sort((a, b) => a - b)).toEqual([11, 12, 13]);
  expect(logs.length).toBe(3);
});

test("closing a fork's PR cancels its runs, not this repository's same-named branch", async () => {
  const { cancelled } = await cancel("closed", pr("main", 42, "someone/fork"), [
    run(31, { event: "pull_request", head_branch: "fredcarle/feat/a-change", head_repository: { full_name: "someone/fork" } }),
    run(32, { event: "pull_request", head_branch: "fredcarle/feat/a-change" }),
  ]);
  expect(cancelled).toEqual([31]);
});

test("closing a deleted fork's PR cancels only the runs of its gone repository at its head commit", async () => {
  const branch = "fredcarle/feat/a-change";
  const { cancelled } = await cancel("closed", pr("main", 42, null), [
    run(51, { event: "pull_request", head_branch: branch, head_repository: null }),
    run(52, { event: "pull_request", head_branch: branch, head_repository: null, head_sha: "other" }),
    // A live repository's branch with the same name and the same public commit.
    run(53, { event: "pull_request", head_branch: branch }),
  ]);
  expect(cancelled).toEqual([51]);
});

test("closing leaves the runs of a reopen that came after it", async () => {
  const branch = "fredcarle/feat/a-change";
  const { cancelled } = await cancel("closed", pr(), [
    run(61, { event: "pull_request", head_branch: branch }),
    run(62, { event: "pull_request", head_branch: branch, created_at: "2026-12-16T12:00:05Z" }),
  ]);
  expect(cancelled).toEqual([61]);
});

test("a run that finishes before the cancel does not fail the job", async () => {
  const { cancelled, logs } = await cancel("dequeued", pr(), [run(21, {}), run(22, {})], [21]);
  expect(cancelled).toEqual([22]);
  expect(logs.some((line) => line.includes("Already finished"))).toBe(true);
});

test("any other cancel error fails the job", async () => {
  let message = "";
  try {
    await runCancel(
      { eventName: "pull_request_target", payload: { action: "closed", pull_request: pr() }, repo: { owner: "o", repo: "r" }, runId: 99 },
      api([run(41, { event: "pull_request", head_branch: "fredcarle/feat/a-change" })], [], [], 500),
      { info: () => {} },
    );
  } catch (error) {
    message = (error as Error).message;
  }
  expect(message).toBe("Server Error");
});
