"""Checks of the runner itself, with stand-ins for the benchmarks."""
import contextlib
import io
import json
import pathlib
import sys
import tempfile
import types
import unittest

import run_benchmarks as runner


def result(name="a", samples=(1.0,)):
    return "MEASURE " + json.dumps({"name": name, "unit": "ms", "samples": list(samples)})


class Run(unittest.TestCase):
    def one(self, code, expect=("a",), timeout=20, exact=False):
        args = [sys.executable, "-c", code, *(["--exact"] if exact else [])]
        workload = {"name": "w", "args": args, "env": {}, "timeout": timeout, "expect": list(expect)}
        with tempfile.TemporaryDirectory() as folder:
            return runner.run_one(workload, "unused", pathlib.Path(folder, "log"))

    def test_collects_what_is_measured(self):
        done = self.one(f"print({result(samples=(3, 1))!r})")
        self.assertEqual((done["problems"], done["measurements"][0]["samples"]), ([], [3, 1]))

    def test_a_crash_a_missing_and_a_second_result_fail(self):
        self.assertEqual(self.one(f"print({result()!r}); exit(3)")["problems"], ["ended with 3"])
        self.assertEqual(self.one("pass")["problems"], ["no result for 'a'"])
        self.assertEqual(self.one(f"print({result()!r}); print({result()!r})")["problems"], ["two results for 'a'"])

    def test_one_that_takes_too_long_is_ended(self):
        done = self.one("import time; time.sleep(60)", expect=(), timeout=0.5)
        self.assertEqual(done["problems"], ["still running after 0.5 s"])

    def test_a_filter_without_a_test_fails(self):
        said = "test result: ok. {} passed; 0 failed"
        self.assertEqual(self.one(f"print({said.format(1)!r})", (), exact=True)["problems"], [])
        self.assertEqual(self.one(f"print({said.format(0)!r})", (), exact=True)["problems"],
                         ["the test did not run and pass"])


class Report(unittest.TestCase):
    def report(self, now, before=None, cpu="x"):
        def write(folder, measured, cpu):
            env = {"rustc": "r", "system": "s", "cpu": cpu, "cpus": 2}
            found = [{"name": name, "unit": "ms", "samples": samples} for name, samples in measured.items()]
            work = [{"name": "w", "log": "00.log", "problems": [], "measurements": found}]
            whole = {"commit": "c", "tier": "pr", "environment": env, "workloads": work}
            pathlib.Path(folder, "results.json").write_text(json.dumps(whole))

        with tempfile.TemporaryDirectory() as a, tempfile.TemporaryDirectory() as b:
            write(a, now, "x")
            if before is not None:
                write(b, before, cpu)
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                self.assertEqual(runner.report(types.SimpleNamespace(results=a, baseline=b)), 0)
            return out.getvalue()

    def test_marks_only_what_changed_much(self):
        text = self.report({"slow": [30], "same": [10], "tiny": [0.2]}, {"slow": [10], "same": [9], "tiny": [0.1]})
        self.assertIn("**+200%**", text)
        self.assertIn("| +11% |", text)
        self.assertIn("| +100% |", text)
        self.assertIn("1 changed by more than", text)

    def test_says_what_can_not_be_compared(self):
        self.assertIn("**No baseline**", self.report({"a": [1]}))
        text = self.report({"new": [1]}, {"old": [1]}, cpu="y")
        self.assertIn("another cpu", text)
        self.assertIn("In the baseline only: old", text)
        self.assertIn("| none |", text)


class Workloads(unittest.TestCase):
    def test_each_has_a_name_of_its_own(self):
        for tier in runner.TIERS.values():
            names = [one["name"] for one in tier]
            self.assertEqual(len(names), len(set(names)))


if __name__ == "__main__":
    unittest.main()
