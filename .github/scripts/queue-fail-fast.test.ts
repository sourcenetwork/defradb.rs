import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const watch = new Function("context", "github", "core", "setTimeout", "process", `return (async () => {
${jobs["queue-fail-fast"].steps[0].with.script}
})();`);

type Job = { name: string; status: string; conclusion: string | null };

// Runs the watcher against a run whose jobs move through `polls`, one list per
// poll; an Error in place of a list is a failed poll.
async function run(polls: (Job[] | Error)[], cancelError?: number) {
  let poll = 0;
  const cancelled: number[] = [];
  const notices: string[] = [];
  const warnings: string[] = [];
  const listed: Record<string, unknown>[] = [];
  await watch(
    { repo: { owner: "o", repo: "r" }, runId: 7 },
    {
      paginate: async (_list: unknown, options: Record<string, unknown>) => {
        listed.push(options);
        const jobs = polls[Math.min(poll++, polls.length - 1)];
        if (jobs instanceof Error) throw jobs;
        return jobs;
      },
      rest: {
        actions: {
          listJobsForWorkflowRunAttempt: () => {},
          cancelWorkflowRun: async ({ run_id }: { run_id: number }) => {
            if (cancelError) {
              const error = new Error("cancel failed") as Error & { status: number };
              error.status = cancelError;
              cancelError = undefined;
              throw error;
            }
            cancelled.push(run_id);
          },
        },
      },
    },
    { notice: (message: string) => notices.push(message), warning: (message: string) => warnings.push(message) },
    (resolve: () => void) => resolve(),
    { env: { GITHUB_RUN_ATTEMPT: "2" } },
  );
  return { cancelled, notices, warnings, polls: poll, listed };
}

const self = { name: "Stop at the first failure", status: "in_progress", conclusion: null };
const going = (name: string) => ({ name, status: "in_progress", conclusion: null });
const done = (name: string, conclusion = "success") => ({ name, status: "completed", conclusion });

test("a queue run is cancelled as soon as one job fails", async () => {
  const { cancelled, notices, polls, listed } = await run([
    [self, going("Unit tests"), going("Testo (in-process)")],
    [self, done("Unit tests", "failure"), going("Testo (in-process)")],
  ]);
  expect(cancelled).toEqual([7]);
  expect(polls).toBe(2);
  expect(notices[0]).toContain("Unit tests failed");
  // It reads the jobs of this run's own attempt.
  expect(listed[0]).toMatchObject({ run_id: 7, attempt_number: 2 });
});

test("a job past its timeout stops the run too", async () => {
  // A job's timeout-minutes ends it cancelled; timed_out is accepted as well.
  for (const conclusion of ["cancelled", "timed_out"]) {
    const { cancelled } = await run([[self, done("Lean Conformance", conclusion), going("Integration (rust)")]]);
    expect(cancelled).toEqual([7]);
  }
});

test("a run whose Merge gate already finished is left as it ended", async () => {
  const { cancelled } = await run([[self, done("C API compatibility", "failure"), done("Merge gate", "failure")]]);
  expect(cancelled).toEqual([]);
});

test("a cancel that fails for a passing reason is retried; one on a finished run ends the watch", async () => {
  const failing = [self, done("Unit tests", "failure"), going("Testo (in-process)")];
  const retried = await run([failing], 502);
  expect(retried.warnings).toHaveLength(1);
  expect(retried.cancelled).toEqual([7]);
  const finished = await run([failing], 409);
  expect(finished.cancelled).toEqual([]);
  expect(finished.polls).toBe(1);
});

test("every listed job done is not the end: a job created later can still fail", async () => {
  // Right after CI scope, its dependants are not listed yet.
  const { cancelled, polls } = await run([
    [self, done("Approve run", "skipped"), done("CI scope")],
    [self, done("Approve run", "skipped"), done("CI scope"), done("Integration (rust)", "failure")],
  ]);
  expect(cancelled).toEqual([7]);
  expect(polls).toBe(2);
});

test("a failed poll is retried, not the end of the watch", async () => {
  const { cancelled, warnings } = await run([
    new Error("Bad Gateway"),
    [self, done("Unit tests", "failure")],
  ]);
  expect(warnings).toHaveLength(1);
  expect(cancelled).toEqual([7]);
});

test("a run whose jobs all pass or skip is never cancelled, and the watch ends with Merge gate", async () => {
  const { cancelled, polls } = await run([
    [self, going("Unit tests"), done("Wizard", "skipped")],
    [self, done("Unit tests"), done("Wizard", "skipped"), going("Merge gate")],
    [self, done("Unit tests"), done("Wizard", "skipped"), done("Merge gate")],
  ]);
  expect(cancelled).toEqual([]);
  expect(polls).toBe(3);
});
