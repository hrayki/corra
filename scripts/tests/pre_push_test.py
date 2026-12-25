import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CHECK = """#!/usr/bin/env bash
printf '%s\\n' "$*" >>"$CHECK_LOG"
grep -q good crates/code.rs
"""


class PrePush(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.repo = self.tmp / "repo"
        self.log = self.tmp / "log"
        who = {f"GIT_{role}_{key}": f"t{at}" for role in ("AUTHOR", "COMMITTER") for key, at in (("NAME", ""), ("EMAIL", "@example.com"))}
        self.env = {"PATH": os.environ["PATH"], "HOME": str(self.tmp), "CHECK_LOG": str(self.log), "GIT_CONFIG_NOSYSTEM": "1", **who}
        subprocess.run(["git", "init", "-q", "--bare", str(self.tmp / "remote")], check=True, env=self.env)
        subprocess.run(["git", "init", "-q", "-b", "next", str(self.repo)], check=True, env=self.env)
        self.write("scripts/check", CHECK)
        (self.repo / "scripts/check").chmod(0o755)
        for name in ("scripts/affected", ".githooks/pre-push"):
            (self.repo / name).parent.mkdir(exist_ok=True)
            shutil.copy2(REPO / name, self.repo / name)
        self.write("crates/code.rs", "good\n")
        self.git("config", "core.hooksPath", ".githooks")
        self.git("remote", "add", "origin", str(self.tmp / "remote"))
        self.commit()
        self.git("push", "-q", "--no-verify", "origin", "next", "next:main")

    def write(self, name, text):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True, capture_output=True)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "change")

    def push(self, *refs):
        return subprocess.run(["git", "push", "-q", "origin", *refs], cwd=self.repo, env=self.env, capture_output=True).returncode == 0

    def checked(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

    def test_a_push_runs_the_quick_checks_its_changes_reach_and_stops_on_a_failure(self):
        self.write("docs/a.md", "a\n")
        self.commit()
        self.assertTrue(self.push("next"))
        self.assertEqual(self.checked(), [])
        self.write("crates/code.rs", "broken\n")
        self.commit()
        self.assertFalse(self.push("next"))
        self.assertEqual(self.checked(), ["quick rust-lint rust-test"])

    def test_someone_elses_unfinished_work_in_the_folder_never_blocks_a_push(self):
        self.write("crates/code.rs", "good, more\n")
        self.commit()
        self.write("crates/code.rs", "broken\n")
        self.assertTrue(self.push("next"))
        self.assertEqual(self.checked(), [])

    def test_a_release_push_of_a_commit_already_on_next_checks_nothing(self):
        self.write("crates/code.rs", "good, more\n")
        self.commit()
        self.assertTrue(self.push("next"))
        self.assertTrue(self.push("next:main"))
        self.assertEqual(len(self.checked()), 1)


if __name__ == "__main__":
    unittest.main()
