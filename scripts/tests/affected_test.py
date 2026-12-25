import importlib.machinery
import importlib.util
import re
import subprocess
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader("affected", str(REPO / "scripts" / "affected"))
affected = importlib.util.module_from_spec(importlib.util.spec_from_loader("affected", loader))
loader.exec_module(affected)

RUNS_IN = (("crates/", "rust-test"), ("helpers/modal/", "modal"), ("web/", "web"), ("desktop/", "desktop"))
UPWARD = re.compile(r"""["'/]((?:\.\./)+[\w@./-]+)["']""")
JOINED = re.compile(r"""((?:["']\.\.["'],\s*)+)((?:["'][\w.-]+["'],?\s*)+)""")


def tracked():
    return subprocess.run(["git", "ls-files"], cwd=REPO, check=True, capture_output=True, text=True).stdout.splitlines()


def upward_paths(text):
    yield from UPWARD.findall(text)
    for ups, rest in JOINED.findall(text):
        yield "../" * ups.count("..") + "/".join(re.findall(r"[\w.-]+", rest))


def files_it_reads(name, files):
    source = REPO / name
    starts = [source.parent, *(p for p in source.parents if (p / "Cargo.toml").exists() and p != REPO)]
    for path in upward_paths(source.read_text(errors="ignore")):
        for start in starts:
            target = (start / path).resolve()
            if target.is_relative_to(REPO):
                inside = target.relative_to(REPO).as_posix()
                yield from (f for f in files if f == inside or f.startswith(inside + "/"))


class Affected(unittest.TestCase):
    def test_each_kind_of_change_runs_the_suites_that_can_see_it(self):
        cases = {
            "docs/development.md": [],
            "README.md": [],
            "crates/corra-hub/src/web.rs": ["rust-lint", "rust-test"],
            "Cargo.lock": ["rust-lint", "rust-test"],
            "web/src/ui/Sidebar.tsx": ["rust-test", "web", "desktop"],
            "web/src/proto/Thread.ts": ["rust-test", "web", "desktop"],
            "web/pnpm-lock.yaml": ["rust-test", "web", "desktop"],
            "web/tests/jump.test.ts": ["web"],
            "web/csp.json": ["rust-lint", "rust-test", "web", "desktop"],
            "web/csp-scene.json": ["rust-lint", "rust-test", "web", "desktop"],
            "desktop/src/main/index.ts": ["desktop"],
            "desktop/src/shared/bridge.ts": ["web", "desktop"],
            "helpers/modal/main.go": ["rust-lint", "modal"],
            "helpers/modal/testdata/contract.json": ["rust-lint", "rust-test", "modal"],
            "machines/base.Dockerfile": ["rust-lint", "rust-test"],
            "scripts/ratchets.json": ["rust-lint", "web", "desktop", "scripts"],
            "scripts/install-desktop.sh": ["desktop", "scripts"],
            ".github/workflows/release.yml": ["scripts"],
            ".github/workflows/ci.yml": ["rust-lint", "rust-test", "modal", "web", "desktop", "scripts"],
        }
        self.assertEqual({path: affected.affected([path]) for path in cases}, cases)

    def test_what_nobody_mapped_and_the_checks_themselves_run_everything(self):
        for path in ("scripts/check", "scripts/affected", "mise.toml", "new-folder/file", "scripts/new"):
            self.assertEqual(affected.affected([path]), list(affected.SUITES), path)

    def test_a_push_runs_every_suite_any_of_its_files_reaches(self):
        self.assertEqual(affected.affected(["docs/a.md", "helpers/modal/main.go", "web/tests/a.test.ts"]), ["rust-lint", "modal", "web"])

    def test_a_file_another_suite_reads_runs_that_suite(self):
        files = tracked()
        read = 0
        for name in files:
            suite = next((suite for folder, suite in RUNS_IN if name.startswith(folder)), None)
            if suite is None:
                continue
            for target in files_it_reads(name, files):
                read += not target.startswith(name.split("/")[0] + "/")
                self.assertIn(suite, affected.suites_for(target), f"{name} reads {target}")
        self.assertGreater(read, 5)


if __name__ == "__main__":
    unittest.main()
