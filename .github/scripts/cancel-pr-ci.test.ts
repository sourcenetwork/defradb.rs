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
  // After the Nth status query (1-based, across passes), the run becomes status.
  changes?: [number, string][];
};

type Pr = {
  number: number;
  base: { ref: string };
  head: { ref: string; repo: { full_name: string; fork: boolean } | null };
  updated_at: string;
  closed_at?: string | null;
  merged: boolean;
};

type ErrorSpec = { status?: number; message: string };

// The dequeue or close happened at noon.
const eventAt = "2026-12-16T12:00:00Z";

function api(
  runs: Run[],
  finished: number[],
  cancelled: number[],
  failWith?: ErrorSpec,
  liveHead: string | null = null,
) {
  const status = new Map(runs.map((run) => [run.id, run.status]));
  let queries = 0;
  const matches = (run: Run, options: Record<string, unknown>) =>
    (!options.event || run.event === options.event) &&
    (!options.status || status.get(run.id) === options.status) &&
    (!options.branch || run.head_branch === options.branch);
  const listed = (options: Record<string, unknown>, candidates = runs) => {
    const result = candidates.filter((run) => matches(run, options));
    queries++;
    for (const run of candidates) {
      for (const [after, next] of run.changes ?? []) if (after === queries) status.set(run.id, next);
    }
    return result;
  };
  return {
    rest: {
      actions: {
        listWorkflowRuns: async (options: Record<string, unknown>) => ({
          data: {
            workflow_runs: listed(options, runs.filter((run) => run.path === `.github/workflows/${options.workflow_id}`)),
          },
        }),
        cancelWorkflowRun: async ({ run_id }: { run_id: number }) => {
          const errorSpec = failWith ?? (finished.includes(run_id) ? { status: 409, message: "Conflict" } : null);
          if (errorSpec) {
            const error = new Error(errorSpec.message) as Error & { status?: number };
            if (errorSpec.status !== undefined) error.status = errorSpec.status;
            throw error;
          }
          cancelled.push(run_id);
        },
      },
    },
    graphql: async () => ({
      repository: {
        pullRequest: {
          isInMergeQueue: liveHead !== null,
          mergeQueueEntry: liveHead !== null ? { headCommit: { oid: liveHead } } : null,
        },
      },
    }),
    paginate: async (list: (options: unknown) => Promise<{ data: { workflow_runs: unknown[] } }>, options: unknown) =>
      (await list(options)).data.workflow_runs,
  };
}

async function cancel(
  action: string,
  pr: Pr,
  runs: Run[],
  opts: { finished?: number[]; failWith?: ErrorSpec; reason?: string; liveHead?: string | null; runId?: number } = {},
) {
  const cancelled: number[] = [];
  const logs: string[] = [];
  await runCancel(
    { eventName: "pull_request", payload: { action, pull_request: pr, reason: opts.reason }, repo: { owner: "o", repo: "r" }, runId: opts.runId ?? 99 },
    api(runs, opts.finished ?? [], cancelled, opts.failWith, opts.liveHead ?? null),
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

const pr = (base = "main", number = 42, repo: string | null = "o/r", fields: Partial<Pr> = {}): Pr => ({
  number,
  base: { ref: base },
  head: { ref: "fredcarle/feat/a-change", repo: repo ? { full_name: repo, fork: repo !== "o/r" } : null },
  updated_at: eventAt,
  closed_at: null,
  merged: false,
  ...fields,
});

test("dequeued cancels only the removed PR's unfinished CI merge-queue runs", async () => {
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
    // Another workflow also triggered by merge_group: its run is not CI's.
    run(11, { name: "Queue conflicts", path: ".github/workflows/queue-conflicts.yml" }),
  ]);
  expect(cancelled.sort((a, b) => a - b)).toEqual([1, 2, 3, 4, 10]);
  // One line per cancelled run.
  expect(logs.length).toBe(5);
});

test("dequeued cancels a stacked PR's queue run on main", async () => {
  // A stacked PR targets the branch below it, but its merge-queue run is on main.
  const { cancelled } = await cancel("dequeued", pr("feat/3941-file-kind"), [
    run(12, { head_branch: "gh-readonly-queue/main/pr-42-6f3511981eea35c10239cf137bae04d7cb4fee1d" }),
    run(13, { head_branch: "gh-readonly-queue/main/pr-420-abc" }),
  ]);
  expect(cancelled).toEqual([12]);
});

test("dequeued keeps the run on the current entry's merge-group commit", async () => {
  // The new run's created_at is the same second as the re-enqueue, or even
  // before this job's record; its commit is the current entry's merge-group
  // commit, so it is the live run and is kept.
  const { cancelled } = await cancel(
    "dequeued",
    pr(),
    [
      run(50, { head_sha: "old" }),
      run(80, { status: "queued", head_sha: "live", created_at: eventAt }),
    ],
    { liveHead: "live" },
  );
  expect(cancelled).toEqual([50]);
});

test("dequeued cancels the removed run while the re-enqueued run does not exist yet", async () => {
  // The PR is back in the queue, but its new entry's run has not been created
  // (or already finished): the only matching run is the removed entry's, on a
  // different merge-group commit.
  const { cancelled } = await cancel("dequeued", pr(), [run(50, { head_sha: "old" })], { liveHead: "live" });
  expect(cancelled).toEqual([50]);
});

test("dequeued leaves runs created after this workflow's own run", async () => {
  // Run ids above this job's belong to a later event, whatever their timestamp.
  const { cancelled } = await cancel(
    "dequeued",
    pr(),
    [run(151, { created_at: "2026-12-16T11:30:00Z" })],
    { runId: 70 },
  );
  expect(cancelled).toEqual([]);
});

test("dequeued by a successful merge leaves its passing queue run alone", async () => {
  const merged = await cancel("dequeued", pr("main", 42, "o/r", { merged: true }), [run(1, {})]);
  expect(merged.cancelled).toEqual([]);
  expect(merged.logs.length).toBe(1);
  const reasonMerge = await cancel("dequeued", pr(), [run(2, {})], { reason: "MERGE" });
  expect(reasonMerge.cancelled).toEqual([]);
  expect(reasonMerge.logs.length).toBe(1);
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
    // A deleted fork's run has no head repository.
    run(19, { event: "pull_request", head_branch: branch, head_repository: null }),
  ]);
  expect(cancelled.sort((a, b) => a - b)).toEqual([11, 12, 13]);
  expect(logs.length).toBe(3);
});

test("a fork's PR is skipped: its read-only token could only fail with 403", async () => {
  // null: the fork was deleted.
  for (const repo of ["someone/fork", null]) {
    for (const action of ["closed", "dequeued"]) {
      const { cancelled, logs } = await cancel(action, pr("main", 42, repo), [
        run(31, {
          event: "pull_request",
          head_branch: "fredcarle/feat/a-change",
          head_repository: repo ? { full_name: repo } : null,
        }),
        run(32, {}),
      ], { failWith: { status: 403, message: "Resource not accessible by integration" } });
      expect(cancelled).toEqual([]);
      expect(logs).toEqual([expect.stringContaining("is from a fork")]);
    }
  }
});

test("closing leaves the runs of a reopen from the same second or later", async () => {
  const branch = "fredcarle/feat/a-change";
  // The close was at noon; the PR's updated_at moved later (a reopen's own
  // update or anything else). A run since the close is timed by closed_at.
  const closed = pr("main", 42, "o/r", { closed_at: eventAt, updated_at: "2026-12-16T12:00:10Z" });
  const { cancelled } = await cancel("closed", closed, [
    run(61, { event: "pull_request", head_branch: branch }),
    run(62, { event: "pull_request", head_branch: branch, created_at: eventAt }),
    run(63, { event: "pull_request", head_branch: branch, created_at: "2026-12-16T12:00:05Z" }),
  ]);
  expect(cancelled).toEqual([61]);
});

test("a run whose status moves between queries is still cancelled", async () => {
  const branch = "fredcarle/feat/a-change";
  const { cancelled } = await cancel("closed", pr(), [
    // Query 4 is `waiting`: in progress then, it moves to waiting just after,
    // so the first pass's `in_progress` query misses it; the second pass sees it.
    run(71, { event: "pull_request", head_branch: branch, status: "in_progress", changes: [[4, "waiting"]] }),
    // Listed as `queued` on query 3, then `waiting` on query 4 and `queued`
    // again in the second pass: seen twice, cancelled once.
    run(72, { event: "pull_request", head_branch: branch, status: "queued", changes: [[3, "waiting"], [4, "queued"]] }),
    // Queued when the `queued` query runs (query 3), then waiting for the
    // `waiting` query and finished before the second pass. Swapping the order
    // of `queued` and `waiting` misses it.
    run(73, { event: "pull_request", head_branch: branch, status: "queued", changes: [[3, "waiting"], [4, "completed"]] }),
  ]);
  expect(cancelled.sort((a, b) => a - b)).toEqual([71, 72, 73]);
});

test("a run that finishes before the cancel does not fail the job", async () => {
  const { cancelled, logs } = await cancel("dequeued", pr(), [run(21, {}), run(22, {})], { finished: [21] });
  expect(cancelled).toEqual([22]);
  expect(logs.some((line) => line.includes("Already finished"))).toBe(true);
});

test("a completed run reported without 409 does not fail the job", async () => {
  const { cancelled, logs } = await cancel("dequeued", pr(), [run(23, {})], {
    failWith: { status: 422, message: "Cannot cancel a workflow run that is completed" },
  });
  expect(cancelled).toEqual([]);
  expect(logs.some((line) => line.includes("Already finished"))).toBe(true);
});

test("any other cancel error fails the job", async () => {
  let message = "";
  try {
    await cancel("closed", pr(), [run(41, { event: "pull_request", head_branch: "fredcarle/feat/a-change" })], {
      failWith: { status: 500, message: "Server Error" },
    });
  } catch (error) {
    message = (error as Error).message;
  }
  expect(message).toBe("Server Error");
});
