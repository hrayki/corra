import importlib.machinery
import importlib.util
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader("ci_plan", str(REPO / "scripts" / "ci-plan"))
ci = importlib.util.module_from_spec(importlib.util.spec_from_loader("ci_plan", loader))
loader.exec_module(ci)

HISTORY = ["a", "b", "c", "d"]
EDITS = {"b": "crates/corra-hub/src/web.rs", "c": "docs/a.md", "d": "Cargo.lock"}
ALL = list(ci.affected.SUITES)


def plan(event, sha, green, before=None):
    def ancestor(old, new):
        return old in HISTORY and HISTORY.index(old) <= HISTORY.index(new)

    def changed(old, new):
        return [EDITS[c] for c in HISTORY[HISTORY.index(old) + 1 : HISTORY.index(new) + 1]]

    return ci.plan(event, sha, before, green, ancestor, changed)


class Plan(unittest.TestCase):
    def test_a_push_checks_everything_since_the_last_commit_that_passed(self):
        self.assertEqual(plan("push", "c", ["b", "a"]), ([], False))
        self.assertEqual(plan("push", "c", ["a"]), (["rust-lint", "rust-test"], False))
        self.assertEqual(plan("push", "d", ["c"]), (["rust-lint", "rust-test"], True))

    def test_a_commit_that_passed_is_not_checked_again(self):
        self.assertEqual(plan("push", "d", ["d", "a"]), ([], False))

    def test_everything_runs_without_a_passed_commit_to_build_on(self):
        self.assertEqual(plan("push", "b", []), (ALL, True))
        self.assertEqual(plan("push", "b", ["elsewhere"]), (ALL, True))
        self.assertEqual(plan("workflow_dispatch", "b", ["b"]), (ALL, False))

    def test_a_pull_request_never_counts_what_passed_elsewhere(self):
        self.assertEqual(plan("pull_request", "b", ["b"], before="a"), (["rust-lint", "rust-test"], False))


if __name__ == "__main__":
    unittest.main()
