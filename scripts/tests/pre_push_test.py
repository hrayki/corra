import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
CHECK = """#!/usr/bin/env bash
cd "$(dirname "$0")/.." || exit
printf '%s\\n' "$*" >>"$CHECK_LOG"
printf '%s\\n' "$PWD" "${CARGO_TARGET_DIR-}" "${CARGO_BUILD_BUILD_DIR-}" >"$CHECK_LOG.build"
[[ ! -f during-check ]] || "$PWD/during-check"
grep -q good crates/code.rs
"""


class PrePush(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = Path(tmp.name)
        self.repo = self.tmp / "repo"
        self.log = self.tmp / "log"
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.tmp),
            "CHECK_LOG": str(self.log),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_AUTHOR_NAME": "t",
            "GIT_AUTHOR_EMAIL": "t@example.com",
            "GIT_COMMITTER_NAME": "t",
            "GIT_COMMITTER_EMAIL": "t@example.com",
        }
        subprocess.run(["git", "init", "-q", "--bare", str(self.tmp / "remote")], check=True, env=self.env)
        subprocess.run(["git", "init", "-q", "-b", "work", str(self.repo)], check=True, env=self.env)
        self.write("scripts/check", CHECK)
        (self.repo / "scripts/check").chmod(0o755)
        for name in ("scripts/affected", ".githooks/pre-push"):
            (self.repo / name).parent.mkdir(exist_ok=True)
            shutil.copy2(REPO / name, self.repo / name)
        self.write("crates/code.rs", "good\n")
        self.write("docs/a.md", "a\n")
        self.git("config", "core.hooksPath", ".githooks")
        self.git("remote", "add", "origin", str(self.tmp / "remote"))
        self.commit("first")
        self.git("push", "-q", "--no-verify", "origin", "work", "work:main")

    def write(self, name, text):
        path = self.repo / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def git(self, *args):
        out = subprocess.run(["git", *args], cwd=self.repo, env=self.env, capture_output=True, text=True)
        self.assertEqual(out.returncode, 0, out.stderr)
        return out.stdout.strip()

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def push(self, *refs):
        out = subprocess.run(
            ["git", "push", "-q", "origin", *refs], cwd=self.repo, env=self.env, capture_output=True, text=True
        )
        return out.returncode == 0

    def checked(self):
        return self.log.read_text().splitlines() if self.log.exists() else []

    def test_a_fix_left_uncommitted_does_not_let_a_bad_commit_through(self):
        self.write("crates/code.rs", "broken\n")
        self.commit("break")
        self.write("crates/code.rs", "good\n")
        self.assertFalse(self.push("work"))
        self.assertEqual((self.repo / "crates/code.rs").read_text(), "good\n")

    def test_a_file_never_added_does_not_let_a_bad_commit_through(self):
        self.write("crates/code.rs", "broken\n")
        self.write("scripts/check", CHECK.replace("crates/code.rs", "crates/*.rs"))
        self.commit("break")
        self.write("crates/forgotten.rs", "good\n")
        self.assertFalse(self.push("work"))
        self.assertTrue((self.repo / "crates/forgotten.rs").exists())

    def test_uncommitted_work_neither_blocks_a_good_commit_nor_is_touched(self):
        self.write("crates/code.rs", "good, more\n")
        self.commit("improve")
        self.write("crates/code.rs", "broken\n")
        self.write("staged.txt", "staged\n")
        self.git("add", "staged.txt")
        self.write("untracked.txt", "untracked\n")
        before = self.git("status", "--porcelain")
        self.assertTrue(self.push("work"))
        self.assertEqual(self.git("status", "--porcelain"), before)
        self.assertEqual((self.repo / "crates/code.rs").read_text(), "broken\n")

    def test_a_separate_copy_never_builds_in_a_folder_another_checkout_uses(self):
        self.env["CARGO_TARGET_DIR"] = self.env["CARGO_BUILD_BUILD_DIR"] = str(self.repo / "target")
        self.write("crates/code.rs", "good, more\n")
        self.commit("improve")
        self.write("untracked.txt", "untracked\n")
        self.assertTrue(self.push("work"))
        tree, *folders = self.log.with_suffix(".build").read_text().splitlines()
        self.assertNotEqual(tree, str(self.repo))
        self.assertEqual(folders, [f"{tree}/target"] * 2)

    def test_a_branch_that_is_not_checked_out_is_checked_as_pushed(self):
        self.git("switch", "-q", "-c", "other")
        self.write("crates/code.rs", "broken\n")
        self.commit("break")
        self.git("switch", "-q", "work")
        self.assertFalse(self.push("other"))

    def test_a_file_changed_while_the_checks_run_is_not_taken_as_pushed(self):
        self.write("crates/code.rs", "broken\n")
        self.write("during-check", "#!/bin/sh\necho good >crates/code.rs\n")
        (self.repo / "during-check").chmod(0o755)
        self.commit("break")
        self.write("scripts/check", CHECK.replace("during-check ]] ||", "during-check || $PWD != */repo ]] ||"))
        self.commit("change files only in the working folder")
        self.assertFalse(self.push("work"))

    def test_a_commit_made_while_the_checks_run_is_not_pushed_unchecked(self):
        self.write("during-check", "#!/bin/sh\ngit commit -q --no-verify --allow-empty -m later\n")
        (self.repo / "during-check").chmod(0o755)
        self.write("scripts/check", CHECK.replace("during-check ]] ||", "during-check || $PWD != */repo ]] ||"))
        self.commit("commit during the checks")
        self.assertFalse(self.push("work"))
        self.assertTrue(self.push("work~1:refs/heads/other"))

    def test_only_the_suites_a_push_reaches_run(self):
        self.write("docs/a.md", "b\n")
        self.commit("docs")
        self.assertTrue(self.push("work"))
        self.assertEqual(self.checked(), [])
        self.write("crates/code.rs", "good again\n")
        self.commit("code")
        self.assertTrue(self.push("work"))
        self.assertEqual(self.checked(), ["rust-lint rust-test"])

    def test_a_new_branch_is_compared_with_main(self):
        self.write("crates/code.rs", "good again\n")
        self.commit("code")
        self.write("docs/a.md", "b\n")
        self.commit("docs")
        self.assertTrue(self.push("work:new"))
        self.assertEqual(self.checked(), ["rust-lint rust-test"])

    def test_main_and_tags_run_everything(self):
        self.write("docs/a.md", "b\n")
        self.commit("docs")
        self.assertTrue(self.push("work:main"))
        self.git("tag", "v1")
        self.assertTrue(self.push("v1"))
        self.assertEqual(self.checked(), ["all", "all"])

    def test_a_remote_commit_this_clone_does_not_have_runs_everything(self):
        clone = self.tmp / "clone"
        subprocess.run(["git", "clone", "-q", "-b", "work", str(self.tmp / "remote"), str(clone)], check=True, env=self.env)
        commit = ["git", "commit", "-q", "--allow-empty", "-m", "elsewhere"]
        subprocess.run(commit, cwd=clone, check=True, env=self.env)
        subprocess.run(["git", "push", "-q", "origin", "work"], cwd=clone, check=True, env=self.env)
        self.write("docs/a.md", "b\n")
        self.commit("docs")
        self.assertTrue(self.push("+work"))
        self.assertEqual(self.checked(), ["all"])

    def test_deleting_a_branch_checks_nothing(self):
        self.git("push", "-q", "--no-verify", "origin", "work:old")
        self.assertTrue(self.push(":old"))
        self.assertEqual(self.checked(), [])


if __name__ == "__main__":
    unittest.main()
