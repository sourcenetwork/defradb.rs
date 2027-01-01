#!/usr/bin/env python3
"""ci-timings.py's grouping of runs on either side of the single-PR rollout."""
import importlib.util
from pathlib import Path
import sys
import unittest

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("ci_timings", Path(__file__).with_name("ci-timings.py"))
timings = importlib.util.module_from_spec(spec)
spec.loader.exec_module(timings)

GATE = {"Merge gate": {}}
# An ordinary pull request before the rollout: the in-process lane and no label.
DEFAULT = {**GATE, "Testo (in-process)": {}, "Lint (default)": {}, "Unit tests": {}}
# One in the middle of a stack: the fast checks, no testo and no label.
STACK = {**GATE, "Lint (default)": {}, "Dependency checks": {}, "Docs": {}}
# One that names a job: a ci: label's doing, before the rollout and after it.
WASM = {**GATE, "Testo (in-process)": {}, "WASM Build Check": {}}
FULL = {**GATE, "Testo (in-process)": {}, "Testo (go-http)": {}, "Testo (rust-http)": {},
        "Legacy integration binaries": {}}
# A single pull request after it: no testo and no lint; the CAR sample is its
# only build.
SINGLE = {**GATE, "Format and scripts": {}, "CAR format check": {}}
# A CAR-format label before the rollout: the only run that named no other job.
CAR = {**GATE, "CAR format check": {}}


class Grouping(unittest.TestCase):
    def group(self, jobs, single_pr_ci, event="pull_request", branch="fredcarle/feat/a-change", car_on_pr=True):
        return timings.workflow_group("ci.yml", event, jobs, single_pr_ci, branch, car_on_pr)

    def test_ordinary_runs_before_the_rollout_keep_their_old_group(self):
        # The in-process lane was every ordinary run's, so it says nothing about a
        # label; calling them labelled would mix them with genuinely labelled runs.
        self.assertEqual(self.group(DEFAULT, False), "CI / lean PR")
        self.assertEqual(self.group(STACK, False), "CI / stack")
        self.assertEqual(self.group(WASM, False), "CI / labelled PR")
        self.assertEqual(self.group(FULL, False), "CI / full PR")
        # Before CAR format check ran on every pull request, seeing it alone
        # still meant a ci:car-format label.
        self.assertEqual(self.group(CAR, False, car_on_pr=False), "CI / labelled PR")

    def test_a_single_pull_request_is_its_own_group(self):
        self.assertEqual(self.group(SINGLE, True), "CI / single PR")
        self.assertEqual(self.group({**SINGLE, "Testo (in-process)": {}}, True), "CI / labelled PR")

    def test_a_ci_fast_label_is_labelled_though_it_names_no_lane(self):
        # ci:fast runs only the fast checks: no testo and no optional job.
        fast = {**SINGLE, "Lint (default)": {}, "Dependency checks": {}, "Docs": {}, "OpenAPI": {}}
        self.assertEqual(self.group(fast, True), "CI / labelled PR")

    def test_a_ci_unit_tests_label_is_labelled(self):
        # ci:unit-test runs only the unit tests: no testo and no fast checks.
        unit = {**SINGLE, "Unit tests / linux, core": {}, "Unit tests / linux, data": {}}
        self.assertEqual(self.group(unit, True), "CI / labelled PR")

    def test_a_ci_code_shape_label_is_labelled(self):
        # ci:code-shape runs only the code shape lints: no testo, fast checks or unit tests.
        shape = {**SINGLE, "Code shape / Code shape (native)": {}, "Code shape / Code shape (wasm)": {}}
        self.assertEqual(self.group(shape, True), "CI / labelled PR")

    def test_a_car_format_label_stays_labelled_until_car_runs_on_every_pull_request(self):
        # Between the single-PR rollout and CAR-on-every-PR, ci:car-format was
        # the only job such a run named, so CAR format check alone is labelled.
        self.assertEqual(self.group(CAR, True, car_on_pr=False), "CI / labelled PR")
        self.assertEqual(self.group(CAR, True), "CI / single PR")

    def test_an_unlabelled_batch_is_not_a_labelled_pull_request(self):
        # A batch's branch runs the in-process lane without any ci: label.
        self.assertEqual(self.group(DEFAULT, True, branch="fredcarle/chore/batch-20261215-2"), "CI / batch")
        self.assertEqual(self.group(FULL, True, branch="fredcarle/chore/batch-20261215-2"), "CI / full PR")

    def test_the_queue_is_grouped_by_what_it_reused(self):
        queue = {**GATE, "Build & Test": {}}
        self.assertEqual(self.group(queue, True, "merge_group"), "CI / queue")
        self.assertEqual(self.group(GATE, True, "merge_group"), "CI / queue reuse")


if __name__ == "__main__":
    unittest.main()
