#!/usr/bin/env python3
"""Compare CI wall times in UTC windows before and after a rollout."""

import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import date, datetime, timedelta, timezone
import json
import math
import re
import statistics
import subprocess
import time


WORKFLOWS = ("ci.yml", "native-consumer.yml", "ci-macos.yml")
# UTC date CAR format check began running on every pull request (#4547).
# A ci:car-format-labelled run before it could show CAR format check without
# any other labelled job, so it still says the run was labelled.
CAR_ON_PR = date(2026, 12, 20)
OPTIONAL_CI = (
    "Feature tests", "Feature checks", "WASM Build Check", "Lean Conformance",
    "Conformance", "Integration (", "Testo (rust-http)",
    "Testo (go-http)", "Testo (cli)", "Legacy integration binaries",
    "CAR format check",
)


def gh_json(*args):
    for attempt in range(4):
        try:
            result = subprocess.run(["gh", *args], capture_output=True, text=True, timeout=45)
        except subprocess.TimeoutExpired:
            error, transient = "request timed out", True
        else:
            if result.returncode == 0:
                return json.loads(result.stdout)
            error = result.stderr.strip()
            transient = any(f"HTTP {status}" in error for status in (429, 500, 502, 503, 504))
        if not transient or attempt == 3:
            raise RuntimeError(f"gh {' '.join(args)}: {error}")
        time.sleep(2 ** attempt)


def gh(repo, *args):
    return gh_json(*args, "-R", repo)


def api(path, *args):
    return gh_json("api", "--method", "GET", path, "--paginate", "--slurp", *args)


def timestamp(value):
    result = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if result.tzinfo is None:
        raise ValueError(f"{value!r} needs a UTC offset")
    return result


def minutes(start, end):
    return (timestamp(end) - timestamp(start)).total_seconds() / 60


def workflow_runs(repo, workflow, start, end):
    runs = gh(
        repo, "run", "list", "--workflow", workflow, "--status", "success",
        "--created", f"{start}..{end - timedelta(days=1)}", "--limit", "1000",
        "--json", "databaseId,createdAt,updatedAt,event,headBranch",
    )
    if len(runs) >= 1000:
        if end - start == timedelta(days=1):
            raise ValueError(f"{workflow} reached GitHub's search limit for {start}")
        middle = start + (end - start) // 2
        return workflow_runs(repo, workflow, start, middle) + workflow_runs(repo, workflow, middle, end)
    return [
        (workflow, run) for run in runs
        if start <= timestamp(run["createdAt"]).date() < end
    ]


BATCH = re.compile(r"^fredcarle/chore/batch-")


def workflow_group(workflow, event, jobs, single_pr_ci, branch="", car_on_pr=True):
    """The group a run belongs to, by the taxonomy in force when it was created.

    Before single-PR CI an ordinary pull request outside the middle of a stack ran
    the in-process testo lane, so that lane does not tell a labelled run from a
    default one on those runs: they keep the groups they were reported in then, and
    a window spanning the rollout does not mix them with genuinely labelled runs.
    """
    if workflow == "native-consumer.yml":
        return f"Native ACP / {event}" if "Native ACP consumer" in jobs else None
    if workflow == "ci-macos.yml":
        if any("macos-fred" in name for name in jobs):
            return "macOS / Tart"
        if any("macos-latest" in name for name in jobs):
            return "macOS / hosted"
        return None
    if "Merge gate" not in jobs:
        return None
    if event == "merge_group":
        return "CI / queue" if "Build & Test" in jobs else "CI / queue reuse"
    if event != "pull_request":
        return f"CI / {event}"
    if {"Testo (go-http)", "Testo (rust-http)", "Legacy integration binaries"} <= jobs.keys():
        return "CI / full PR"
    # A batch's branch runs the tree jobs with no label at all, so it is neither a
    # labelled nor a single pull request.
    if BATCH.match(branch or ""):
        return "CI / batch"
    # An optional job ran only when a label named it, before the rollout and
    # after it: a ci:<job> label for a wasm, lean, conformance, feature, testo
    # or integration job is what lands here. The fast checks and the in-process
    # lane are not in OPTIONAL_CI. CAR format check runs on every pull request
    # only from CAR_ON_PR; before that its presence alone still means a
    # ci:car-format label. ci:fast names no lane; it is handled below.
    if any(name.startswith(OPTIONAL_CI) and (name != "CAR format check" or not car_on_pr) for name in jobs):
        return "CI / labelled PR"
    if not single_pr_ci:
        return "CI / lean PR" if "Testo (in-process)" in jobs else "CI / stack"
    # With no lane named, a single pull request starts the in-process lane only
    # as a labelled run, runs the fast checks only for ci:fast, Code shape only
    # for ci:code-shape, and the unit tests only for ci:unit-test. Unit tests ran on every pull request before
    # the rollout, so they say nothing about a label until here. With none of
    # these, it is the single-PR group: no testo lane, and only the hosted
    # checks (Format and scripts, C API compatibility, CAR format check).
    if "Testo (in-process)" in jobs or "Lint (default)" in jobs or any(name.startswith(("Unit tests", "Code shape")) for name in jobs):
        return "CI / labelled PR"
    return "CI / single PR"


def sample(repo, entry, cutover):
    workflow, run = entry
    pages = api(f"repos/{repo}/actions/runs/{run['databaseId']}/jobs?filter=latest&per_page=100")
    jobs = {job["name"]: job for page in pages for job in page["jobs"] if job["conclusion"] == "success"}
    created = timestamp(run["createdAt"])
    group = workflow_group(workflow, run["event"], jobs, created.date() >= cutover,
                           run.get("headBranch", ""), created.date() >= CAR_ON_PR)
    if group is None:
        return []
    rows = [(group, "Workflow", minutes(run["createdAt"], run["updatedAt"]))]
    for name, job in jobs.items():
        if name != "Queue conflicts":
            rows.append((group, name, minutes(job["started_at"], job["completed_at"])))
    if "Approve run" in jobs and "Merge gate" in jobs:
        rows.append((group, "Approval to Merge gate",
                     minutes(jobs["Approve run"]["completed_at"], jobs["Merge gate"]["completed_at"])))
    return rows


def batch_sample(repo, batch):
    number, sep, pushed = batch.partition("=")
    if not number.isdecimal() or (sep and not pushed):
        raise ValueError(f"Expected PR or PR=PUSHED_AT, got {batch!r}")
    pr = gh(repo, "pr", "view", number, "--json",
            "statusCheckRollup,mergedAt,headRefName,headRefOid,headRepository")
    if not pushed and pr["headRepository"]:
        activity = api(f"repos/{pr['headRepository']['nameWithOwner']}/activity",
                       "-f", f"ref=refs/heads/{pr['headRefName']}", "-f", "time_period=quarter")
        pushed = max(
            (item["timestamp"] for page in activity for item in page
             if item["after"] == pr["headRefOid"]
             and item["activity_type"] in {"push", "force_push", "branch_creation"}),
            default="",
        )
    if not pushed:
        raise ValueError(f"Cannot find batch #{number}'s final push. Supply PR=PUSHED_AT.")
    push_time = timestamp(pushed)
    merged = timestamp(pr["mergedAt"]) if pr["mergedAt"] else None
    checks = []
    for check in pr["statusCheckRollup"]:
        if check.get("workflowName") == "Cancel PR CI on close":
            continue
        completed = check.get("completedAt")
        if not completed or completed.startswith("0001-"):
            completed = check.get("startedAt")
        if not completed:
            return push_time.date(), None
        finished = timestamp(completed)
        if finished < push_time:
            continue
        result = check.get("conclusion", check.get("state"))
        if result not in {"SUCCESS", "NEUTRAL", "SKIPPED"} or (merged and finished > merged):
            return push_time.date(), None
        checks.append(finished)
    elapsed = (max(checks) - push_time).total_seconds() / 60 if checks else -1
    return push_time.date(), elapsed if elapsed >= 0 else None


def summarize(values):
    if not values:
        return "—"
    p90 = sorted(values)[math.ceil(len(values) * 0.9) - 1]
    return f"{len(values)} / {statistics.median(values):.1f} / {p90:.1f}"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cutover", type=date.fromisoformat, help="first post-rollout day (YYYY-MM-DD)")
    parser.add_argument("-R", "--repo", default="sourcenetwork/defradb.rs")
    parser.add_argument("--days", type=int, default=14, help="days on each side of cutover")
    parser.add_argument("--batch", action="append", default=[], metavar="PR[=PUSHED_AT]",
                        help="batch PR, optionally with its final push time and UTC offset (repeatable)")
    args = parser.parse_args()
    if args.days < 1:
        parser.error("--days must be positive")

    before = args.cutover - timedelta(days=args.days)
    requested_end = args.cutover + timedelta(days=args.days)
    end = min(requested_end, datetime.now(timezone.utc).date())
    print(f"UTC windows: [{before}, {args.cutover}) and [{args.cutover}, {end})", flush=True)
    if end < requested_end:
        print(f"Post-rollout window is partial until {requested_end}.", flush=True)
    windows = [defaultdict(list), defaultdict(list)]
    with ThreadPoolExecutor(max_workers=6) as pool:
        for index, (start, stop) in enumerate(((before, args.cutover), (args.cutover, end))):
            if start >= stop:
                continue
            entries = [entry for workflow in WORKFLOWS
                       for entry in workflow_runs(args.repo, workflow, start, stop)]
            for rows in pool.map(lambda entry: sample(args.repo, entry, args.cutover), entries):
                for group, job, duration in rows:
                    windows[index][group, job].append(duration)
    for batch in args.batch:
        day, elapsed = batch_sample(args.repo, batch)
        if elapsed is None:
            print(f"Batch {batch.split('=', 1)[0]} has no passing check rollup for the supplied push.")
        elif before <= day < end:
            windows[int(day >= args.cutover)]["Batch", "Final push to passing checks"].append(elapsed)

    print("Successful runs and jobs. Workflow includes queue time. Job timing starts on the runner.")
    if args.batch:
        print("Batch readiness estimates pr-ready.sh from GitHub's current check rollup.")
    print("Group | Job | Before (n / median min / p90 min) | After (n / median min / p90 min)")
    print("--- | --- | --- | ---")
    for key in sorted(windows[0].keys() | windows[1].keys()):
        first, second = (summarize(window[key]) for window in windows)
        print(f"{key[0]} | {key[1]} | {first} | {second}")


if __name__ == "__main__":
    main()
