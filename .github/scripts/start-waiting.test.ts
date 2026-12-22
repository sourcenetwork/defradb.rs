import { expect, test } from "bun:test";

const { jobs } = Bun.YAML.parse(await Bun.file(".github/workflows/ci.yml").text());
const startWaiting = jobs["start-waiting"].steps.find(
  (step: { uses?: string }) => step.uses?.startsWith("actions/github-script"),
);
const runStartWaiting = new Function("context", "github", "core", "setTimeout", "Date", `return (async () => {
${startWaiting.with.script}
})();`);

const waiting = "Waiting for CI approval";

// One pull request run of the workflow it names, as the API shows it: the jobs it
// holds, and whether its gate left the waiting notice. A job's id is its run's.
type Run = { id: number; workflow: string; status: string; names: string[]; notices: string[] };

// The runs of every workflow, newest first, that `start-waiting` re-runs.
async function start(list: Run[], warnings: string[] = []): Promise<number[]> {
  const run = (id: number) => list.find((candidate) => candidate.id === id)!;
  const rerun: number[] = [];
  let clock = 0;
  await runStartWaiting(
    { payload: { pull_request: { head: { sha: "head" } } }, repo: { owner: "o", repo: "r" } },
    {
      rest: {
        actions: {
          listWorkflowRuns: async ({ workflow_id }: { workflow_id: string }) => ({
            data: { workflow_runs: list.filter((r) => r.workflow === workflow_id) },
          }),
          getWorkflowRun: async ({ run_id }: { run_id: number }) => ({ data: run(run_id) }),
          listJobsForWorkflowRun: async ({ run_id }: { run_id: number }) => ({
            data: run(run_id).names.flatMap((name) => [
              ...(name === gateJob ? [{ name: skippedGate, id: -1, status: "completed", conclusion: "skipped" }] : []),
              { name, id: run_id, status: "completed", conclusion: "success" },
            ]),
          }),
          reRunWorkflow: async ({ run_id }: { run_id: number }) => { rerun.push(run_id); },
        },
        checks: {
          listAnnotations: async ({ check_run_id }: { check_run_id: number }) => ({
            data: run(check_run_id).notices.map((title) => ({ title })),
          }),
        },
      },
      paginate: async (list: (...args: unknown[]) => Promise<{ data: unknown }>, ...args: unknown[]) =>
        (await list(...args)).data,
    },
    { info: () => {}, warning: (message: string) => { warnings.push(message); } },
    (resolve: () => void) => resolve(),
    // Each read moves the clock, so a run that never finishes still ends its wait.
    Object.assign(Object.create(Date), { now: () => (clock += 60_000) }),
  );
  return rerun;
}

const workflow = "native-consumer.yml";
const scopeJob = "Native consumer scope";
// The skipped `Approve run` job comes first, as ci-approved.yml declares it first.
const gateJob = "Wait for CI approval / Check";
const skippedGate = "Wait for CI approval / Approve run";
const providerJob = "Native ACP consumer";

test("a label-triggered run that waits for nothing does not hide the run waiting for approval", async () => {
  const rerun = await start([
    { id: 12, workflow, status: "completed", names: [scopeJob], notices: [] },
    { id: 11, workflow, status: "completed", names: [gateJob, providerJob], notices: [waiting] },
  ]);
  expect(rerun).toEqual([11]);
});

test("the newest waiting run is the one re-run", async () => {
  const rerun = await start([
    { id: 21, workflow, status: "completed", names: [gateJob, providerJob], notices: [waiting] },
    { id: 20, workflow, status: "completed", names: [gateJob, providerJob], notices: [waiting] },
  ]);
  expect(rerun).toEqual([21]);
});

test("an approved run still going ends the walk without a warning", async () => {
  // A label that qualifies nothing, added while the approved run X is still
  // running: the walk must not poll X until the deadline and report it unfinished.
  const warnings: string[] = [];
  const rerun = await start([
    { id: 32, workflow, status: "completed", names: [scopeJob], notices: [] },
    { id: 31, workflow, status: "in_progress", names: [gateJob, providerJob], notices: [] },
    { id: 30, workflow, status: "completed", names: [gateJob, providerJob], notices: [waiting] },
  ], warnings);
  expect(rerun).toEqual([]);
  expect(warnings).toEqual([]);
});
